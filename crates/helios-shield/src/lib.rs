#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::{MimeType, Resource, ResourceType};
use arc_swap::ArcSwap;
use helios_core::{
    ContainerId, CoreError, CosmeticPayload, ShieldDecision, ShieldPort, ShieldStats,
};

/// Tracking query parameters stripped automatically on top-level document navigations.
const TRACKING_QUERY_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "mc_eid",
    "mc_cid",
    "igshid",
    "yclid",
    "msclkid",
    "_hsenc",
    "_hsmi",
];

/// Baseline built-in filter rules covering banners, trackers, YouTube streaming ads,
/// and Spotify Web audio/video ads (EasyList / EasyPrivacy / uBlock Origin syntax).
pub const DEFAULT_SHIELD_RULES: &[&str] = &[
    // General ad & tracker networks
    "||doubleclick.net^",
    "||googlesyndication.com^",
    "||google-analytics.com^",
    "||googletagmanager.com^",
    "||adservice.google.com^",
    "||pagead2.googlesyndication.com^",
    "||analytics.tiktok.com^",
    "||connect.facebook.net/signals/*",
    // YouTube video ad endpoints, telemetry, scriptlets & cosmetic rules
    "||youtube.com/api/stats/ads^",
    "||youtube.com/pagead/*",
    "||youtube.com/ptracking^",
    "||youtube.com/get_midroll_info^",
    "||googlevideo.com/videoplayback*&ctier=L*&oad=$media,xmlhttprequest",
    "youtube.com##+js(json-prune, adPlacements playerAds adSlots)",
    "youtube.com##+js(set-constant, ytInitialPlayerResponse.adPlacements, undefined)",
    "youtube.com##.ytp-ad-module, ytd-ad-slot-renderer, ytd-promoted-sparkles-web-renderer",
    // Spotify Web audio/video ad endpoints, scriptlets & cosmetic rules
    "||spclient.wg.spotify.com/ads/*",
    "||spclient.wg.spotify.com/ad-logic/*",
    "||audio-ak-spotify-com.akamaized.net/audio/*ad*",
    "||adeventtracker.spotify.com^",
    "open.spotify.com##+js(json-prune, ad_slots ads)",
    "open.spotify.com##[data-testid=\"ad-slot\"], [data-testid=\"leaderboard-ad\"]",
    // Surrogate script redirection example for anti-breakage
    "||googlesyndication.com/pagead/js/adsbygoogle.js$script,redirect=noopjs",
];

/// Lock-free network, scriptlet, and cosmetic shield engine backed by `adblock-rust` + `ArcSwap`.
/// Safe to query synchronously from CEF's `TID_IO` thread with zero mutex contention.
pub struct HeliosShield {
    engine: ArcSwap<Engine>,
    allowlist: ArcSwap<HashSet<(Option<ContainerId>, String)>>,
    stream_safe_mode: AtomicBool,
    ads_blocked: AtomicU64,
    trackers_blocked: AtomicU64,
}

impl Default for HeliosShield {
    fn default() -> Self {
        Self::with_default_rules()
    }
}

impl HeliosShield {
    #[must_use]
    pub fn new() -> Self {
        Self::with_default_rules()
    }

    /// Initializes `HeliosShield` with built-in streaming + tracker rules and surrogate/scriptlet resources.
    #[must_use]
    pub fn with_default_rules() -> Self {
        let engine = build_engine_from_rules(DEFAULT_SHIELD_RULES.iter().copied());
        Self::from_engine(engine)
    }

    /// Builds `HeliosShield` from an arbitrary set of EasyList / EasyPrivacy / uBlock Origin rules.
    #[must_use]
    pub fn from_rules<'a, I>(rules: I) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        let engine = build_engine_from_rules(rules);
        Self::from_engine(engine)
    }

    #[must_use]
    pub fn from_engine(engine: Engine) -> Self {
        Self {
            engine: ArcSwap::from_pointee(engine),
            allowlist: ArcSwap::from_pointee(HashSet::new()),
            stream_safe_mode: AtomicBool::new(true),
            ads_blocked: AtomicU64::new(0),
            trackers_blocked: AtomicU64::new(0),
        }
    }

    /// Enables or disables Stream-Safe live channel protection (`.m3u8`, `.mpd`, `.ts`, `.m4s`,
    /// live player tokens, and live WebSockets).
    pub fn set_stream_safe_mode(&self, enabled: bool) {
        self.stream_safe_mode.store(enabled, Ordering::Release);
    }

    #[must_use]
    pub fn is_stream_safe_mode(&self) -> bool {
        self.stream_safe_mode.load(Ordering::Acquire)
    }

    /// Atomically swaps the compiled `adblock::Engine` without blocking CEF's `TID_IO` thread.
    pub fn swap_engine(&self, new_engine: Engine) {
        self.engine.store(Arc::new(new_engine));
    }

    /// Rebuilds the engine from fresh filter list strings and atomically swaps it in.
    pub fn reload_from_rules<'a, I>(&self, rules: I)
    where
        I: IntoIterator<Item = &'a str>,
    {
        let new_engine = build_engine_from_rules(rules);
        self.swap_engine(new_engine);
    }

    /// Serializes the compiled engine to a compact binary cache on disk for < 30 ms cold startup.
    pub fn serialize_to_file(&self, path: &Path) -> Result<(), CoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| CoreError::Shield(format!("failed to create cache dir: {err}")))?;
        }
        let guard = self.engine.load();
        let bytes = guard.serialize();
        std::fs::write(path, bytes)
            .map_err(|err| CoreError::Shield(format!("failed to write shield cache: {err}")))
    }

    /// Loads a pre-compiled binary engine snapshot from disk (`deserialize`) and attaches
    /// scriptlet/surrogate resources so cold startup stays well under 30 ms.
    pub fn load_from_file(path: &Path) -> Result<Self, CoreError> {
        let bytes = std::fs::read(path)
            .map_err(|err| CoreError::Shield(format!("failed to read shield cache: {err}")))?;
        let mut engine = Engine::default();
        engine
            .deserialize(&bytes)
            .map_err(|err| CoreError::Shield(format!("failed to deserialize shield cache: {err:?}")))?;
        engine.use_resources(default_scriptlet_resources());
        Ok(Self::from_engine(engine))
    }

    /// Returns `true` if `source_url`'s domain is allowlisted globally or for `container_id`.
    #[must_use]
    pub fn is_allowlisted(&self, container_id: ContainerId, source_url: &str) -> bool {
        let Some(domain) = extract_domain(source_url) else {
            return false;
        };
        let guard = self.allowlist.load();
        guard.contains(&(Some(container_id), domain.clone())) || guard.contains(&(None, domain))
    }

    /// Extracts cosmetic element-hiding CSS rules and uBO-compatible scriptlets (`injected_script`)
    /// for `url`, respecting per-container allowlists.
    #[must_use]
    pub fn cosmetic_resources(&self, url: &str, container_id: ContainerId) -> CosmeticPayload {
        if self.is_allowlisted(container_id, url) {
            return CosmeticPayload::default();
        }

        let guard = self.engine.load();
        let res = guard.url_cosmetic_resources(url);

        let css_rules = if res.hide_selectors.is_empty() {
            String::new()
        } else {
            let mut selectors: Vec<&str> = res.hide_selectors.iter().map(String::as_str).collect();
            selectors.sort_unstable();
            format!("{} {{ display: none !important; }}", selectors.join(", "))
        };

        CosmeticPayload {
            css_rules,
            injected_script: res.injected_script,
            generichide: res.generichide,
        }
    }
}

impl ShieldPort for HeliosShield {
    fn evaluate_request(
        &self,
        url: &str,
        source_url: &str,
        resource_type: &str,
        container_id: ContainerId,
    ) -> ShieldDecision {
        if self.is_allowlisted(container_id, source_url) {
            return ShieldDecision::Allow {
                sanitized_url: None,
            };
        }

        // Stream-Safe exception: never interrupt live HLS/DASH manifests, transport segments,
        // live player tokens, or live stream WebSockets.
        if self.is_stream_safe_mode() && is_live_stream_request(url, resource_type) {
            return ShieldDecision::Allow {
                sanitized_url: None,
            };
        }

        let Ok(req) = Request::new(url, source_url, resource_type, "GET") else {
            return ShieldDecision::Allow {
                sanitized_url: None,
            };
        };

        let engine = self.engine.load();
        let result = engine.check_network_request(&req);

        if result.filter.is_some() {
            if matches!(resource_type, "ping" | "xmlhttprequest" | "other") {
                self.trackers_blocked.fetch_add(1, Ordering::Relaxed);
            } else {
                self.ads_blocked.fetch_add(1, Ordering::Relaxed);
            }
            return ShieldDecision::Block {
                matched_rule: result.filter.map(|f| format!("{f:?}")),
                redirect_data_url: result.redirect,
            };
        }

        let sanitized_url = if resource_type == "document" {
            strip_tracking_query_params(url)
        } else {
            None
        };

        ShieldDecision::Allow { sanitized_url }
    }

    fn set_site_allowlisted(
        &self,
        container_id: Option<ContainerId>,
        domain: &str,
        allowlisted: bool,
    ) -> Result<(), CoreError> {
        let normalized = domain.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(CoreError::Shield(String::from("domain cannot be empty")));
        }

        self.allowlist.rcu(|current| {
            let mut next = (**current).clone();
            let key = (container_id, normalized.clone());
            if allowlisted {
                next.insert(key);
            } else {
                next.remove(&key);
            }
            next
        });
        Ok(())
    }

    fn stats(&self) -> ShieldStats {
        ShieldStats {
            ads_blocked: self.ads_blocked.load(Ordering::Relaxed),
            trackers_blocked: self.trackers_blocked.load(Ordering::Relaxed),
        }
    }
}

fn build_engine_from_rules<'a, I>(rules: I) -> Engine
where
    I: IntoIterator<Item = &'a str>,
{
    let list_text = rules.into_iter().collect::<Vec<_>>().join("\n");
    let mut filter_set = FilterSet::new(false);
    filter_set.add_filter_list(list_text, ParseOptions::default());
    let mut engine = Engine::new_with_filter_set(filter_set);
    engine.use_resources(default_scriptlet_resources());
    engine
}

/// Built-in uBO-compatible scriptlets and surrogate resources for streaming ad deflection
/// (YouTube / Spotify Web) and anti-breakage redirects.
/// Note: `adblock-rust` expects base64-encoded `Resource::content` for both `Mime` and `Template`.
fn default_scriptlet_resources() -> Vec<Resource> {
    const JSON_PRUNE_JS: &str = "(()=>{const props=('{{1}}').split(/\\s+/).filter(Boolean);const orig=JSON.parse;JSON.parse=function(...a){const r=orig.apply(this,a);if(r&&typeof r==='object'){for(const p of props){delete r[p];}}return r;};})();";
    const SET_CONSTANT_JS: &str = "(()=>{const chain='{{1}}'.split('.');let cur=window;for(let i=0;i<chain.length-1;i++){cur=cur&&cur[chain[i]];if(!cur)return;}const leaf=chain[chain.length-1];try{Object.defineProperty(cur,leaf,{get:()=>undefined,set:()=>{},configurable:true});}catch(_){}})();";

    vec![
        Resource {
            name: String::from("noopjs"),
            aliases: vec![String::from("noop.js")],
            kind: ResourceType::Mime(MimeType::ApplicationJavascript),
            content: encode_base64(b"// noop\nvoid 0;"),
            dependencies: Vec::new(),
            permission: Default::default(),
        },
        Resource {
            name: String::from("json-prune.js"),
            aliases: vec![String::from("json-prune")],
            kind: ResourceType::Template,
            content: encode_base64(JSON_PRUNE_JS.as_bytes()),
            dependencies: Vec::new(),
            permission: Default::default(),
        },
        Resource {
            name: String::from("set-constant.js"),
            aliases: vec![String::from("set-constant")],
            kind: ResourceType::Template,
            content: encode_base64(SET_CONSTANT_JS.as_bytes()),
            dependencies: Vec::new(),
            permission: Default::default(),
        },
    ]
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Extracts a normalized lowercase hostname from a URL string without extra crates.
#[must_use]
pub fn extract_domain(url: &str) -> Option<String> {
    let without_scheme = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))
        .unwrap_or(url.trim());
    let host_port = without_scheme.split('/').next()?;
    let host = host_port.split(':').next()?.trim().to_ascii_lowercase();
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// Strips known tracking query parameters (`utm_*`, `fbclid`, `gclid`, `mc_eid`, `igshid`, etc.)
/// while preserving functional parameters and URL fragments. Returns `Some(clean_url)` only if modified.
#[must_use]
pub fn strip_tracking_query_params(url: &str) -> Option<String> {
    let q_idx = url.find('?')?;
    let base = &url[..q_idx];
    let rest = &url[q_idx + 1..];

    let (query, fragment) = match rest.find('#') {
        Some(hash_idx) => (&rest[..hash_idx], Some(&rest[hash_idx..])),
        None => (rest, None),
    };

    let mut kept = Vec::new();
    let mut removed_any = false;

    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
        let is_tracking = key.starts_with("utm_") || TRACKING_QUERY_PARAMS.contains(&key.as_str());
        if is_tracking {
            removed_any = true;
        } else {
            kept.push(pair);
        }
    }

    if !removed_any {
        return None;
    }

    let mut out = String::from(base);
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(frag) = fragment {
        out.push_str(frag);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn blocks_youtube_and_spotify_streaming_ads_and_redirects_surrogates() {
        let shield = HeliosShield::with_default_rules();
        let cid = ContainerId::new();

        // YouTube ad telemetry / pagead
        let yt_ad = shield.evaluate_request(
            "https://www.youtube.com/api/stats/ads?adformat=15_2_1",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "xmlhttprequest",
            cid,
        );
        assert!(matches!(yt_ad, ShieldDecision::Block { .. }));

        // Spotify Web audio ad endpoint
        let sp_ad = shield.evaluate_request(
            "https://spclient.wg.spotify.com/ads/v1/stream",
            "https://open.spotify.com/",
            "xmlhttprequest",
            cid,
        );
        assert!(matches!(sp_ad, ShieldDecision::Block { .. }));

        // Surrogate redirect (noopjs)
        let surrogate = shield.evaluate_request(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://news.example.com/",
            "script",
            cid,
        );
        assert!(matches!(
            surrogate,
            ShieldDecision::Block {
                redirect_data_url: Some(_),
                ..
            }
        ));

        let stats = shield.stats();
        assert_eq!(stats.ads_blocked + stats.trackers_blocked, 3);
    }

    #[test]
    fn extracts_cosmetic_css_and_scriptlets_for_youtube_and_spotify() {
        let shield = HeliosShield::with_default_rules();
        let cid = ContainerId::new();

        let yt = shield.cosmetic_resources("https://www.youtube.com/watch?v=abc123", cid);
        assert!(yt.css_rules.contains("ytd-ad-slot-renderer"));
        assert!(yt.injected_script.contains("adPlacements"));

        let spotify = shield.cosmetic_resources("https://open.spotify.com/track/123", cid);
        assert!(spotify.css_rules.contains("ad-slot"));
        assert!(spotify.injected_script.contains("ad_slots"));
    }

    #[test]
    fn strips_tracking_query_params_without_breaking_functional_params() {
        let clean = strip_tracking_query_params(
            "https://www.youtube.com/watch?v=abc123&utm_source=twitter&fbclid=XYZ&gclid=123#t=42s",
        );
        assert_eq!(
            clean.as_deref(),
            Some("https://www.youtube.com/watch?v=abc123#t=42s")
        );

        let untouched = strip_tracking_query_params("https://www.youtube.com/watch?v=abc123");
        assert!(untouched.is_none());
    }

    #[test]
    fn allowlist_is_scoped_per_container() {
        let shield = HeliosShield::with_default_rules();
        let work = ContainerId::new();
        let personal = ContainerId::new();

        shield
            .set_site_allowlisted(Some(work), "www.youtube.com", true)
            .expect("allowlist work");

        let work_dec = shield.evaluate_request(
            "https://www.youtube.com/api/stats/ads",
            "https://www.youtube.com/watch?v=1",
            "xmlhttprequest",
            work,
        );
        assert!(matches!(work_dec, ShieldDecision::Allow { .. }));

        let personal_dec = shield.evaluate_request(
            "https://www.youtube.com/api/stats/ads",
            "https://www.youtube.com/watch?v=1",
            "xmlhttprequest",
            personal,
        );
        assert!(matches!(personal_dec, ShieldDecision::Block { .. }));
    }

    #[test]
    fn binary_serialization_roundtrip_loads_under_30ms() {
        let shield = HeliosShield::with_default_rules();
        let cache_path = std::env::temp_dir().join(format!("helios-shield-{}.bin", Uuid::new_v4()));

        shield
            .serialize_to_file(&cache_path)
            .expect("serialize engine");

        let start = Instant::now();
        let restored = HeliosShield::load_from_file(&cache_path).expect("deserialize engine");
        let elapsed = start.elapsed();

        assert!(
            elapsed.as_millis() < 30,
            "cold deserialization took {}ms (budget < 30ms)",
            elapsed.as_millis()
        );

        let decision = restored.evaluate_request(
            "https://doubleclick.net/pixel.js",
            "https://example.com/",
            "script",
            ContainerId::new(),
        );
        assert!(matches!(decision, ShieldDecision::Block { .. }));

        let _ = std::fs::remove_file(&cache_path);
    }

    #[test]
    fn swap_engine_updates_rules_atomically() {
        let shield = HeliosShield::from_rules(["||ads.old.test^"]);
        let cid = ContainerId::new();
        assert!(matches!(
            shield.evaluate_request("https://ads.new.test/a.js", "https://site.test", "script", cid),
            ShieldDecision::Allow { .. }
        ));

        shield.reload_from_rules(["||ads.new.test^"]);
        assert!(matches!(
            shield.evaluate_request("https://ads.new.test/a.js", "https://site.test", "script", cid),
            ShieldDecision::Block { .. }
        ));
    }

    #[test]
    fn stream_safe_protects_live_channels_while_blocking_ads() {
        let shield = HeliosShield::with_default_rules();
        let cid = ContainerId::new();

        // Live HLS/DASH manifests, transport segments, live tokens, and live WebSockets pass untouched.
        for (url, rtype) in [
            ("https://usher.ttvnw.net/api/channel/hls/live.m3u8?token=abc", "xmlhttprequest"),
            ("https://cdn.live.example/stream/manifest.mpd", "media"),
            ("https://cdn.live.example/chunk/seg_0042.ts", "media"),
            ("https://cdn.live.example/chunk/init_0042.m4s", "media"),
            ("wss://irc-ws.chat.twitch.tv/", "websocket"),
        ] {
            assert!(
                matches!(
                    shield.evaluate_request(url, "https://www.twitch.tv/channel", rtype, cid),
                    ShieldDecision::Allow { .. }
                ),
                "Stream-Safe must allow live URL: {url}"
            );
        }

        // Ad networks & VOD pre-rolls remain blocked.
        assert!(matches!(
            shield.evaluate_request(
                "https://doubleclick.net/gampad/ads?sz=640x480",
                "https://www.youtube.com/watch?v=123",
                "xmlhttprequest",
                cid,
            ),
            ShieldDecision::Block { .. }
        ));
    }
}

/// Detects live-channel streaming requests (HLS/DASH manifests, transport segments,
/// live player tokens, and live WebSockets) so Stream-Safe never interrupts live broadcasts.
#[must_use]
pub fn is_live_stream_request(url: &str, resource_type: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if resource_type.eq_ignore_ascii_case("websocket")
        || lower.starts_with("wss://")
        || lower.starts_with("ws://")
    {
        return true;
    }

    let path_only = lower.split('?').next().unwrap_or(&lower);
    let is_stream_ext = path_only.ends_with(".m3u8")
        || path_only.ends_with(".mpd")
        || path_only.ends_with(".ts")
        || path_only.ends_with(".m4s")
        || path_only.ends_with(".cmfv")
        || path_only.ends_with(".cmfa");

    if is_stream_ext {
        return true;
    }

    // Live playback token / manifest endpoints (non-ad paths)
    (lower.contains("live=1")
        || lower.contains("/live/")
        || lower.contains("livestream")
        || lower.contains("usher.ttvnw.net")
        || lower.contains("live-video.net"))
        && !lower.contains("doubleclick")
        && !lower.contains("googlesyndication")
        && !lower.contains("/pagead/")
}
