# Helios — Arquitectura del Sistema

> **Versión:** 1.0  
> **Plataformas objetivo:** macOS (Apple Silicon `aarch64-apple-darwin`) y Windows (`x86_64-pc-windows-msvc` / `aarch64-pc-windows-msvc`)  
> **Motor de renderizado:** Chromium Embedded Framework (CEF) vía `cef` (Rust C-API bindings)  
> **Capa de aplicación e interfaz:** Rust 1.85+ (Edition 2024), `iced` + `wgpu` (Metal en macOS / DirectX 12 en Windows), SQLite (`rusqlite` + FTS5), `adblock-rust`

---

## 0. Principios de Diseño y Decisiones Arquitectónicas

Helios separa estrictamente el **motor de renderizado web** (CEF, encargado exclusivamente de Blink, V8, Skia, WebGL/WebGPU, Widevine DRM, extensiones y DevTools) de la **capa de producto** (escrita 100% en Rust: gestión de memoria y pestañas, espacios aislados, filtrado de red, almacenamiento local, barra de comandos y shell nativo).

| Decisión | Elección en Helios | Justificación técnica |
| :--- | :--- | :--- |
| **Motor Web** | CEF (Chromium Embedded Framework) | Compatibilidad web del 100% (WebGL2/WebGPU, DRM Widevine, WebRTC, DevTools nativos) sin servicios de Google, sin telemetría de Chrome y con control total sobre `CefRequestContext` y `CefResourceRequestHandler`. |
| **Toolkit UI** | `iced` sobre `wgpu` + puentes nativos (`objc2-app-kit` / `windows-rs`) | Backend GPU nativo (Metal en Apple Silicon, DX12 en Windows), modelo reactivo determinista (Elm architecture) fácil de sincronizar con el bus de eventos de `helios-core`, acceso directo a `raw-window-handle` 0.6 y sin acoplamiento a monorepos externos. |
| **Integración de Viewport CEF** | **Híbrida: Native Child-View (`NSView`/`HWND`) + Ventana Flotante de Overlay** | Montar cada navegador CEF como vista nativa hija garantiza 120Hz ProMotion, IME nativo del SO, DRM por hardware (Widevine) y cero copias extra de GPU. Los elementos que deben flotar sobre el contenido web (Barra de Comandos, menús contextuales, popovers) se renderizan en una ventana overlay nativa (`NSPanel` en macOS / `WS_POPUP` layered `HWND` en Windows) sincronizada en coordenadas con la ventana principal. |
| **Bucle de eventos CEF** | `external_message_pump = true` unificado | macOS exige ejecutar CEF en el hilo principal (`AppKit`). Usar `OnScheduleMessagePumpWork` despertando el event loop de `winit`/`iced` unifica el ciclo de vida en macOS y Windows sin race conditions ni deadlocks de hilos. |
| **Bloqueo de Red** | `adblock-rust` (motor de Brave) en `CefResourceRequestHandler` | Interceptación sincrónica en el hilo `TID_IO` de CEF antes de abrir sockets TCP/QUIC. Actualización de listas lock-free mediante `ArcSwap<adblock::Engine>`. |
| **Persistencia** | SQLite embebido (`rusqlite`, modo `WAL`, `FTS5`) | Cero dependencias externas, lecturas concurrentes sin bloqueo para la barra de comandos (< 5 ms), actor escritor dedicado en segundo plano. |
| **Telemetría y Privacidad** | Zero-telemetry por construcción | Flags de endurecimiento en `OnBeforeCommandLineProcessing` (`--disable-background-networking`, `--disable-domain-reliability`, `--disable-component-update`, `--no-pings`, `--disable-breakpad`, sin claves API de Google) y suspensión automática de pestañas inactivas para contener el consumo de RAM. |

### Vista General de Componentes

```mermaid
flowchart TB
    subgraph BrowserProcess["Proceso Principal (helios — Rust)"]
        UI["helios-ui\n(iced + wgpu + Native Vibrancy/Mica\n+ Overlay Command Palette)"]
        CORE["helios-core\n(Estado, Espacios, Pestañas,\nSplit View, Event Bus, Tab Suspender)"]
        STORAGE["helios-storage\n(SQLite WAL + FTS5\nActor de escritura + Pool lectura)"]
        SHIELD["helios-shield\n(adblock-rust + ArcSwap\nCosmetic Rules + Stats)"]
        CEF_BRIDGE["helios-cef\n(CefApp, CefClient, ContextManager,\nResourceRequestHandler, IPC)"]
    end

    subgraph CEFSubprocesses["Subprocesos CEF (helios-helper)"]
        GPU["GPU Process\n(Metal / DX12 / WebGL / Widevine)"]
        NET["Network Service\n(Sockets, QUIC/TLS, DNS)"]
        REND_A["Renderer Process — Contenedor A\n(Blink + V8 + Cosmetic Injection)"]
        REND_B["Renderer Process — Contenedor B\n(Blink + V8 + Cosmetic Injection)"]
    end

    UI <-->|Comandos / Estado| CORE
    CORE <-->|Persistencia / FTS5| STORAGE
    CORE <-->|Control de Browsers / Containers| CEF_BRIDGE
    CEF_BRIDGE -->|OnBeforeResourceLoad en TID_IO| SHIELD
    SHIELD -->|Contadores / Bloqueos| CORE
    CEF_BRIDGE <-->|IPC / Mojo / Child Views| GPU
    CEF_BRIDGE <-->|Interceptación de red| NET
    CEF_BRIDGE <-->|CefRequestContext A| REND_A
    CEF_BRIDGE <-->|CefRequestContext B| REND_B
```

---

## 1. Estructura del Cargo Workspace

El repositorio se organiza como un Cargo Workspace único con separación estricta de responsabilidades y dependencias unidireccionales (sin ciclos). Los binarios finales (`helios` y `helios-helper`) son capas finas que ensamblan los crates.

```text
helios/
├── Cargo.toml                        # Definición del workspace, dependencias compartidas, perfiles release/lto
├── Cargo.lock
├── rust-toolchain.toml               # Toolchain Rust fijada (ej. 1.85+)
├── docs/
│   └── ARCHITECTURE.md               # Este documento
├── scripts/
│   ├── fetch-cef.py                  # Descarga y verifica SHA-256 de binarios CEF (macOS arm64 / Win x64)
│   └── bundle-macos.sh               # Empaquetado de Helios.app + Helios Helper*.app + codesign
├── apps/
│   ├── helios/                       # Binario principal (Browser Process)
│   │   ├── Cargo.toml
│   │   └── src/main.rs               # Bootstrap de CEF, inicialización de logging, lanzamiento de UI
│   └── helios-helper/                # Binario de subprocesos CEF (Renderer, GPU, Utility, Plugin)
│       ├── Cargo.toml
│       └── src/main.rs               # CefExecuteProcess + CefRenderProcessHandler (inyección cosmética/IPC)
└── crates/
    ├── helios-core/                  # Dominio, máquina de estados, bus de eventos y políticas
    ├── helios-cef/                   # Puente seguro en Rust con la C-API de CEF
    ├── helios-shield/                # Motor adblock-rust, listas de filtros y reglas por dominio
    ├── helios-storage/               # SQLite (WAL + FTS5), migraciones, repositorio de historial/sesiones
    └── helios-ui/                    # Shell gráfico GPU (iced/wgpu), sidebar, split-view, command palette
```

### Grafo de Dependencias entre Crates

```mermaid
flowchart LR
    APP["apps/helios"] --> UI["helios-ui"]
    APP --> CORE["helios-core"]
    APP --> CEF["helios-cef"]
    APP --> STORAGE["helios-storage"]
    APP --> SHIELD["helios-shield"]

    HELPER["apps/helios-helper"] --> CEF

    UI --> CORE
    CEF --> CORE
    CEF --> SHIELD
    STORAGE --> CORE
    SHIELD --> CORE
```

> **Regla de arquitectura:** `helios-core` **no depende** de `cef`, `wgpu`, `iced`, `rusqlite` ni `adblock`. Define únicamente tipos de dominio, traits de puertos (`BrowserEngine`, `StoragePort`, `ShieldPort`), comandos y eventos. Esto permite compilar y probar toda la lógica de negocio (pestañas, árboles de split-view, contenedores, suspensión de memoria, atajos) con `cargo test` en milisegundos sin inicializar CEF ni GPU.

### Responsabilidades por Crate

#### 1.1 `crates/helios-core`
Núcleo de dominio puro y máquina de estados del navegador.
- **`model/`**: Identificadores fuertemente tipados (`SpaceId`, `ContainerId`, `TabId`, `PaneId`, `WindowId`), entidades `Space`, `ContainerProfile`, `Tab`, `NavigationState`, `SplitNode` (árbol binario recursivo para vistas divididas horizontales/verticales con ratios ajustables).
- **`bus/`**: Bus de eventos bidireccional basado en canales tipados (`UiCommand` -> `CoreEngine` -> `BrowserCommand` / `StorageCommand` / `UiEvent`).
- **`lifecycle/`**: Gestor de suspensión de pestañas (`TabSuspender`). Monitoriza inactividad y presión de memoria; tras un umbral configurable (ej. 15 min), solicita a `helios-cef` destruir el `CefBrowser` de pestañas en segundo plano (excepto pestañas con audio activo, WebRTC o fijadas) conservando URL, título, favicon, `ContainerId` y posición de scroll para restauración instantánea al reactivar.
- **`commands/`**: Registro unificado de comandos (`CommandRegistry`) con búsqueda fuzzy (`nucleo-matcher`) que alimenta la Barra de Comandos (cambiar pestaña, mover pestaña a otro espacio, dividir vista, alternar Shield, buscar historial, abrir DevTools, crear contenedor efímero).

#### 1.2 `crates/helios-cef`
Capa de integración segura con Chromium Embedded Framework.
- **`build.rs`**: Localiza la distribución CEF descargada en `target/cef/<platform>-<version>`, enlaza `libcef` (Windows) o `Chromium Embedded Framework.framework` (macOS vía `CefScopedLibraryLoader` en tiempo de ejecución).
- **`app/`**: Implementación de `CefApp`, `CefBrowserProcessHandler` (switches de privacidad, `OnScheduleMessagePumpWork`) y `CefRenderProcessHandler` (para `helios-helper`: inyección de CSS cosmético y bridge IPC mínimo).
- **`context/`**: `ContainerContextManager` — creación, caché, aislamiento de disco/memoria y destrucción ordenada de múltiples `CefRequestContext` independientes.
- **`client/`**: Implementación de `CefClient` y sus handlers (`CefLifeSpanHandler`, `CefDisplayHandler`, `CefLoadHandler`, `CefRequestHandler`, `CefKeyboardHandler`, `CefDownloadHandler`, `CefFocusHandler`).
- **`network/`**: `HeliosResourceRequestHandler` conectado a `helios-shield`.
- **`platform/`**:
  - `macos.rs`: Hosting de `CefBrowser` dentro de un `NSView` hijo, cálculo de coordenadas invertidas (Y-up de AppKit vs Y-down de UI), manejo de `NSApp` y `CrAppProtocol`.
  - `windows.rs`: Hosting de `CefBrowser` como `HWND` hijo (`WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS`), `SetWindowPos` con `SWP_NOZORDER | SWP_NOACTIVATE` para redimensionado sin parpadeo al arrastrar el divisor de Split View, y DPI scaling (`GetDpiForWindow`).

#### 1.3 `crates/helios-shield`
Motor de filtrado de red y contenido de baja latencia.
- **`engine.rs`**: Envoltorio sobre `adblock::Engine` almacenado en `Arc<ArcSwap<adblock::Engine>>` para lecturas lock-free desde el hilo IO de CEF y recargas atómicas en caliente.
- **`lists.rs`**: Gestor de listas (EasyList, EasyPrivacy, Peter Lowe's, uBlock Annoyances, listas personalizadas). Serialización en formato binario (`engine.serialize_raw()` / `deserialize`) para arranque en frío en < 30 ms en lugar de parsear texto plano cada vez.
- **`policy.rs`**: Reglas de excepción por sitio (`allowlist`), por contenedor y modo estricto (bloqueo de trackers de terceros, CNAME cloaking, pings, beacons, WebRTC IP leak policy).
- **`cosmetic.rs`**: Extracción de selectores CSS de ocultación (`url_cosmetic_resources`) y scriptlets para inyectar en el documento tras el bloqueo de red.
- **`stats.rs`**: Contadores atómicos por pestaña y globales (anuncios bloqueados, trackers bloqueados, bytes ahorrados estimados).

#### 1.4 `crates/helios-storage`
Persistencia local rápida, resiliente a cierres abruptos y buscable.
- **`db.rs`**: Pool de conexiones de lectura + hilo escritor único dedicado sobre SQLite con:
  - `PRAGMA journal_mode = WAL;`
  - `PRAGMA synchronous = NORMAL;`
  - `PRAGMA foreign_keys = ON;`
  - `PRAGMA temp_store = MEMORY;`
  - `PRAGMA mmap_size = 268435456;` (256 MB)
- **`migrations/`**: Migraciones versionadas SQL embebidas (`include_str!`).
- **`schema`**:
  - `spaces (id, name, icon, accent_color, default_container_id, sort_order, created_at)`
  - `containers (id, name, color, storage_dir, is_ephemeral, shield_mode, user_agent_override)`
  - `tabs_session (id, space_id, container_id, pane_id, url, title, favicon_blob, is_pinned, is_suspended, last_active_at, sort_order)`
  - `split_layouts (space_id, layout_json)`
  - `history_visits (id, url, normalized_url, title, container_id, visited_at, visit_count)`
  - `history_fts` (tabla virtual `FTS5` sincronizada por triggers sobre `url` y `title` con tokenizador `unicode61 remove_diacritics 2` para autocompletado instantáneo).
  - `shield_rules (scope_type, scope_id, domain, action, created_at)`

#### 1.5 `crates/helios-ui`
Interfaz nativa acelerada por GPU con estética tipo Zed/Obsidian/Arc.
- **`shell/`**: Ventana principal de `iced` sobre `wgpu`. Gestiona el layout global:
  - **Barra lateral vertical (Sidebar)** colapsable y redimensionable: selector de Espacios (con indicador de Contenedor activo), pestañas fijadas, pestañas activas con indicador de audio/suspensión, y panel compacto de estadísticas de Shield.
  - **Área de Viewport (Split View)**: Reserva rectángulos exactos en el layout (`ViewportRect { x, y, width, height, scale_factor }`) y emite `UiCommand::SyncViewports(Vec<(TabId, ViewportRect)>)` en cada cambio de tamaño o arrastre del divisor. `helios-cef` posiciona los `NSView`/`HWND` nativos directamente sobre esos rectángulos con precisión de píxel físico.
  - **Barra superior minimalista / integrada en título**: Controles de ventana nativos (`traffic lights` integrados en macOS, `WM_NCHITTEST` custom chrome en Windows), indicador de contenedor (borde/píldora de color), estado TLS/Shield.
- **`overlay/`**: Ventana flotante borderless (`NSPanel` con `NSWindowLevel::Floating` en macOS; `WS_POPUP | WS_EX_LAYERED` en Windows) dedicada exclusivamente a la **Barra de Comandos (`Cmd+K` / `Ctrl+K`)**, el selector rápido de contenedores y menús desplegables. Al ser una ventana nativa superior, se dibuja limpiamente **encima** de los viewports WebGL/DRM de CEF sin artefactos de z-order.
- **`platform/vibrancy.rs`**:
  - **macOS (Apple Silicon)**: Inyección de `NSVisualEffectView` (`NSVisualEffectMaterial::Sidebar` / `UnderWindowBackground`, `NSVisualEffectBlendingMode::BehindWindow`) detrás de la superficie transparente de `wgpu` en la barra lateral y en la barra de comandos, con `CAMetalLayer.opaque = false`.
  - **Windows 11**: Aplicación de `DWMWA_SYSTEMBACKDROP_TYPE` (`DWMSBT_MAINWINDOW` Mica / `DWMSBT_TRANSIENTWINDOW` Acrylic) mediante `windows-rs` + `DwmExtendFrameIntoClientArea`, con fallback limpio a superficie semitransparente compuesta en `wgpu` en Windows 10.

---

## 2. Aislamiento Real de Sesiones (Contenedores)

En Helios, un **Contenedor** (`ContainerProfile`) es una frontera criptográfica y de almacenamiento real a nivel de motor Chromium, no un simple filtro de cookies en JavaScript. Cada Espacio (ej. *Personal*, *Trabajo*, *Cliente A*, *Investigación*) o pestaña individual puede vincularse a un `ContainerId` distinto, permitiendo sesiones simultáneas en los mismos dominios (ej. tres cuentas de GitHub, AWS y Google abiertas lado a lado en Split View) con aislamiento total.

### 2.1 Mecanismo en CEF: Múltiples `CefRequestContext` Independientes

CEF aísla el estado de red y almacenamiento a través de `CefRequestContext`. Dos instancias de `CefBrowser` creadas con distintos `CefRequestContext` (cada uno con su propio `cache_path` o en modo efímero) no comparten:
- Cookies (`CefCookieManager` independiente por contexto).
- `localStorage`, `sessionStorage`, `IndexedDB`, `Cache Storage`, `FileSystem API`.
- Service Workers y registro de Push/Background Sync.
- Caché HTTP, caché de credenciales HTTP Auth y caché de sesiones TLS/HSTS.

```mermaid
flowchart TD
    subgraph AppData["Directorio de Datos de Helios (root_cache_path)"]
        ROOT["profiles/\n(root_cache_path en CefSettings)"]
        C1["profiles/containers/c_personal/\n(Cookies, LocalStorage, IndexedDB, Cache)"]
        C2["profiles/containers/c_work/\n(Cookies, LocalStorage, IndexedDB, Cache)"]
        C3["profiles/containers/c_client_x/\n(Cookies, LocalStorage, IndexedDB, Cache)"]
        EPH["[Solo RAM — cache_path = \"\"]\nContenedor Efímero"]
    end

    MGR["ContainerContextManager\n(HashMap&lt;ContainerId, Arc&lt;ContainerEntry&gt;&gt;)"]

    MGR -->|CefRequestContext::CreateContext| RC1["CefRequestContext #1\n(Personal)"]
    MGR -->|CefRequestContext::CreateContext| RC2["CefRequestContext #2\n(Trabajo)"]
    MGR -->|CefRequestContext::CreateContext| RC3["CefRequestContext #3\n(Cliente X)"]
    MGR -->|CefRequestContext::CreateContext| RC4["CefRequestContext #4\n(Efímero)"]

    RC1 --- C1
    RC2 --- C2
    RC3 --- C3
    RC4 --- EPH

    RC1 --> B1["CefBrowser: Tab 1 (github.com — Cuenta Personal)"]
    RC2 --> B2["CefBrowser: Tab 2 (github.com — Cuenta Empresa)"]
    RC2 --> B3["CefBrowser: Tab 3 (slack.com — Empresa)"]
    RC4 --> B4["CefBrowser: Tab 4 (Sesión desechable)"]
```

### 2.2 Reglas Críticas de `root_cache_path` y `cache_path` en CEF

Chromium impone restricciones estrictas que, si se violan, provocan que CEF caiga silenciosamente al contexto global o aborte en el arranque:

1. **Jerarquía obligatoria de directorios:** `CefSettings::root_cache_path` debe apuntar al directorio padre (ej. `~/Library/Application Support/Helios/profiles` en macOS o `%LOCALAPPDATA%\Helios\profiles` en Windows). Todo `CefRequestContextSettings::cache_path` de un contenedor persistente **debe ser un subdirectorio estricto** de `root_cache_path` (ej. `<root_cache_path>/containers/<container_uuid>`).
2. **Contenedores efímeros (Incógnito por pestaña o espacio):** Se instancian con `cache_path = ""` y `persist_session_cookies = 0`. Todo vive en memoria; al cerrar la última pestaña del contenedor y soltar el `CefRequestContext`, CEF destruye todo el estado en RAM sin tocar disco.
3. **Unicidad por `ContainerId`:** Nunca se deben crear dos `CefRequestContext` apuntando al mismo `cache_path` simultáneamente (provoca corrupción del lock de LevelDB/SQLite de Chromium). `ContainerContextManager` actúa como registro único (`HashMap<ContainerId, ContainerEntry>`) protegido y consultado antes de crear cualquier pestaña.

### 2.3 Diseño de `ContainerContextManager` en `crates/helios-cef`

```rust
pub struct ContainerEntry {
    pub id: ContainerId,
    pub is_ephemeral: bool,
    pub cache_path: Option<PathBuf>,
    pub request_context: cef::RequestContext,
    pub active_tabs: AtomicUsize,
}

pub struct ContainerContextManager {
    root_cache_path: PathBuf,
    shield: Arc<HeliosShield>,
    contexts: RwLock<HashMap<ContainerId, Arc<ContainerEntry>>>,
}

impl ContainerContextManager {
    /// Obtiene o crea el CefRequestContext aislado para un ContainerId.
    /// Debe invocarse en el hilo UI de CEF (TID_UI).
    pub fn get_or_create(&self, profile: &ContainerProfile) -> Result<Arc<ContainerEntry>, CefError> {
        if let Some(existing) = self.contexts.read().get(&profile.id) {
            return Ok(Arc::clone(existing));
        }

        let cache_path = if profile.is_ephemeral {
            None
        } else {
            let dir = self.root_cache_path
                .join("containers")
                .join(profile.id.as_uuid_string());
            std::fs::create_dir_all(&dir)?;
            Some(dir)
        };

        let mut settings = cef::RequestContextSettings::default();
        if let Some(ref path) = cache_path {
            settings.cache_path = cef::CefString::from(path.to_str().unwrap());
            settings.persist_session_cookies = 1;
        } else {
            settings.cache_path = cef::CefString::default(); // En memoria (efímero)
            settings.persist_session_cookies = 0;
        }

        // Cada contexto lleva su propio RequestContextHandler con referencia al ContainerId y al Shield
        let handler = HeliosRequestContextHandler::new(profile.id, Arc::clone(&self.shield));
        let request_context = cef::RequestContext::create_context(Some(&settings), Some(handler))
            .ok_or(CefError::ContextCreationFailed(profile.id))?;

        let entry = Arc::new(ContainerEntry {
            id: profile.id,
            is_ephemeral: profile.is_ephemeral,
            cache_path,
            request_context,
            active_tabs: AtomicUsize::new(0),
        });

        self.contexts.write().insert(profile.id, Arc::clone(&entry));
        Ok(entry)
    }
}
```

### 2.4 Prevención de Fugas entre Contenedores

Un aislamiento de contexto se rompe fácilmente si no se controlan cinco vectores específicos de Chromium. Helios cierra los cinco:

1. **Popups y `window.open` (`CefLifeSpanHandler::OnBeforePopup`):**
   Por defecto, un popup hereda el contexto padre solo si no se sobrescribe. En `OnBeforePopup`, Helios intercepta la creación del popup, la cancela como ventana suelta no gestionada y abre una nueva pestaña dentro del **mismo `ContainerId`** (o permite abrir en otro contenedor si el usuario hace `Cmd/Ctrl+Click` con modificador), pasando explícitamente el `CefRequestContext` correspondiente.
2. **Service Workers y peticiones fuera de frame:**
   Al registrar `HeliosRequestContextHandler` directamente en `CefRequestContext::create_context`, el método `GetResourceRequestHandler` del contexto intercepta también peticiones de Service Workers, prefetch y fetch en segundo plano asociadas a ese contenedor, evitando que escapen a `helios-shield` o mezclen políticas.
3. **Descargas (`CefDownloadHandler`):**
   Las descargas se etiquetan con el `ContainerId` origen y se enrutan a través del `CefBrowser` del contexto que las inició, nunca usando un downloader global con cookies compartidas.
4. **Limpieza y borrado de un Contenedor:**
   Cuando el usuario elimina un contenedor, `ContainerContextManager` cierra primero todas sus pestañas (`CloseBrowser(true)`), espera a que `active_tabs == 0` en `OnBeforeClose`, retira la entrada del mapa para soltar el último `CefRequestContext` (liberando los file handles de Chromium) y finalmente elimina el subdirectorio `containers/<uuid>` del disco.
5. **Política de preferencias por contexto:**
   Al inicializar cada `CefRequestContext` (`OnRequestContextInitialized`), Helios configura preferencias aisladas vía `SetPreference`: política de WebRTC (`webrtc.ip_handling_policy = "disable_non_proxied_udp"`), DNS-over-HTTPS y desactivación de `autofill.profile_enabled` / `credentials_enable_service` para evitar telemetría o sincronización cruzada.

---

## 3. Interceptor de Red Nativo (`CefResourceRequestHandler` + `adblock-rust`)

El bloqueo en Helios ocurre **en el proceso del navegador, en el hilo `TID_IO` de CEF, antes de que el Network Service abra una conexión TCP/QUIC o envíe una petición DNS**. Esto ofrece ventajas deterministas frente a las extensiones Manifest V3 (`declarativeNetRequest`): sin límite de reglas, soporte completo para filtros de red y cosméticos, cero overhead de serialización IPC por request y bloqueo total de telemetría de terceros.

### 3.1 Flujo de Interceptación de una Petición

```mermaid
sequenceDiagram
    participant Blink as Renderer (Blink/V8)
    participant CEF_IO as CEF Network/IO Thread (TID_IO)
    participant RRH as HeliosResourceRequestHandler
    participant Shield as helios-shield (ArcSwap<adblock::Engine>)
    participant Core as helios-core (Stats / UI)
    participant Net as Internet (TCP/QUIC)

    Blink->>CEF_IO: Solicita recurso (script, XHR, img, beacon, subdocument)
    CEF_IO->>RRH: OnBeforeResourceLoad(browser, frame, request)
    RRH->>RRH: Extrae url, source_url (top-level), resource_type, container_id
    RRH->>Shield: check_network_request(url, source_url, resource_type, container_id)
    Note over Shield: Lectura lock-free via ArcSwap::load() (< 50 µs)

    alt Bloqueado por regla de red
        Shield-->>RRH: ShieldDecision::Block { filter, redirect_asset }
        RRH->>Core: try_send(ShieldBlockedEvent { tab_id, domain, category })
        alt Tiene recurso surrogate (ej. noopjs / 1x1 pixel)
            RRH-->>CEF_IO: Redirige a data: URL surrogate / ResourceHandler sintético
        else Bloqueo puro
            RRH-->>CEF_IO: Return RV_CANCEL (0 bytes salen de la máquina)
        end
    else Permitido
        Shield-->>RRH: ShieldDecision::Allow { strip_headers, strip_query_params }
        RRH->>RRH: Limpia parámetros de tracking (utm_*, fbclid, gclid) y headers (Referer/Ping)
        RRH-->>CEF_IO: Return RV_CONTINUE
        CEF_IO->>Net: Envía petición HTTP/3 / TLS
    end
```

### 3.2 Mapeo de `CefResourceType` a `adblock-rust`

`adblock-rust` espera tipos de recurso estándar del motor de filtros (compatibles con EasyList/uBlock). `HeliosResourceRequestHandler` traduce `cef::ResourceType` sin asignaciones en heap (`&'static str`):

| `cef::ResourceType` | Tipo en `adblock-rust` | Nota de comportamiento |
| :--- | :--- | :--- |
| `RT_MAIN_FRAME` | `"document"` | Nunca se bloquea silenciosamente sin pantalla intersticial si coincide con regla estricta; actualiza el `source_url` de la pestaña. |
| `RT_SUB_FRAME` | `"subdocument"` | Bloquea iframes publicitarios y trackers embebidos. |
| `RT_STYLESHEET` | `"stylesheet"` | — |
| `RT_SCRIPT` | `"script"` | Soporta redirección a *surrogates* (`noop.js`) para evitar rotura de páginas. |
| `RT_IMAGE` / `RT_FAVICON` | `"image"` | — |
| `RT_FONT_RESOURCE` | `"font"` | — |
| `RT_XHR` / `RT_FETCH` | `"xmlhttprequest"` | Intercepta APIs de analítica y telemetría SPA. |
| `RT_PING` / `RT_CSP_REPORT` | `"ping"` | Bloqueado por defecto en modo estricto (`navigator.sendBeacon`). |
| `RT_MEDIA` | `"media"` | — |
| `RT_SERVICE_WORKER` / `RT_SHARED_WORKER` | `"other"` | Interceptado vía `CefRequestContextHandler::GetResourceRequestHandler`. |

### 3.3 Implementación del Motor Lock-Free y Handler

El hilo `TID_IO` de CEF es la ruta crítica de latencia de todo el navegador. Por eso `helios-shield` prohíbe `Mutex` o `RwLock` bloqueantes durante la evaluación de peticiones y utiliza `arc_swap::ArcSwap`:

```rust
// crates/helios-shield/src/engine.rs
use adblock::{Engine, request::Request};
use arc_swap::ArcSwap;
use std::sync::Arc;

pub enum ShieldDecision {
    Allow { sanitized_url: Option<String> },
    Block { matched_rule: Option<String>, redirect_data_url: Option<String> },
}

pub struct HeliosShield {
    engine: ArcSwap<Engine>,
    allowlist: ArcSwap<HashSet<(Option<ContainerId>, String)>>, // (container_id, eTLD+1)
}

impl HeliosShield {
    /// Evaluación sincrónica lock-free segura para llamar desde CEF TID_IO.
    pub fn evaluate(
        &self,
        url: &str,
        source_url: &str,
        resource_type: &str,
        container_id: ContainerId,
    ) -> ShieldDecision {
        // 1. Verificar bypass por dominio/contenedor
        if self.is_allowlisted(container_id, source_url) {
            return ShieldDecision::Allow { sanitized_url: None };
        }

        // 2. Construir Request de adblock-rust
        let Ok(req) = Request::new(url, source_url, resource_type) else {
            return ShieldDecision::Allow { sanitized_url: None };
        };

        // 3. Evaluar contra snapshot inmutable del motor (cero bloqueos)
        let engine = self.engine.load();
        let result = engine.check_network_request(&req);

        if result.matched {
            return ShieldDecision::Block {
                matched_rule: result.filter,
                redirect_data_url: result.redirect,
            };
        }

        // 4. Saneamiento de parámetros de rastreo (fbclid, gclid, utm_*, mc_eid) en navegaciones
        let sanitized_url = if resource_type == "document" {
            strip_tracking_query_params(url)
        } else {
            None
        };

        ShieldDecision::Allow { sanitized_url }
    }

    /// Actualización de listas en caliente (ejecutada en hilo de fondo, swap atómico).
    pub fn swap_engine(&self, new_engine: Engine) {
        self.engine.store(Arc::new(new_engine));
    }
}
```

Y en `crates/helios-cef/src/network.rs`:

```rust
// Invocado en TID_IO por CEF antes de enviar la petición a red
fn on_before_resource_load(
    &self,
    browser: Option<cef::Browser>,
    frame: Option<cef::Frame>,
    request: cef::Request,
    _callback: cef::Callback,
) -> cef::ReturnValue {
    let url = request.url().to_string();
    let source_url = self.resolve_top_level_url(browser.as_ref(), frame.as_ref(), &request);
    let rtype = map_cef_resource_type(request.resource_type());

    match self.shield.evaluate(&url, &source_url, rtype, self.container_id) {
        ShieldDecision::Block { matched_rule, redirect_data_url } => {
            self.telemetry_tx.try_send(ShieldEvent::Blocked {
                tab_id: self.tab_id,
                container_id: self.container_id,
                url,
                rule: matched_rule,
            }).ok();

            if let Some(data_url) = redirect_data_url {
                request.set_url(&data_url);
                return cef::ReturnValue::Continue;
            }
            cef::ReturnValue::Cancel
        }
        ShieldDecision::Allow { sanitized_url } => {
            if let Some(clean) = sanitized_url {
                request.set_url(&clean);
            }
            // Eliminar headers de rastreo redundantes (ej. X-Client-Data si existiera)
            strip_tracking_headers(&request);
            cef::ReturnValue::Continue
        }
    }
}
```

### 3.4 Defensa en Profundidad: Redirecciones y Filtrado Cosmético

1. **Re-evaluación en redirecciones (`OnResourceRedirect`):** Los rastreadores ocultan su destino detrás de redirecciones 302 en dominios de primera parte. `HeliosResourceRequestHandler::on_resource_redirect` vuelve a evaluar `new_url` contra `HeliosShield`; si coincide, sobrescribe `new_url` con una URL vacía/cancelada antes de seguir el salto.
2. **Filtrado Cosmético (Element Hiding):** Bloquear la petición de red deja cajas vacías de anuncios. Al dispararse `CefLoadHandler::on_load_start` / `on_loading_state_change`, el proceso principal consulta `engine.url_cosmetic_resources(url)` y envía las reglas CSS (hoja de estilos oculta) al proceso `helios-helper` vía `CefProcessMessage` (`helios.shield.inject_css`), inyectándolas en el DOM del documento sin exponer APIs privilegiadas a las páginas web.
3. **Resolución de `source_url` confiable:** Nunca se confía únicamente en el header `Referer` (que puede venir vacío por `Referrer-Policy: no-referrer`). Se consulta primero `browser.main_frame().url()` cacheado atómicamente en el `CefClient` de la pestaña, con fallback a `request.first_party_for_cookies()`.

---

## 4. Plan de Desarrollo por Fases Completas (Fase 1 a Fase 4)

Cada fase entrega un ejecutable compilable en macOS (Apple Silicon) y Windows, con criterios de verificación empíricos obligatorios antes de avanzar a la siguiente fase. No existen prototipos desechables: el código de la Fase 1 evoluciona directamente hasta la Fase 4.

### Fase 1 — Fundación del Workspace, Puente CEF y Shell GPU Nativo

**Objetivo:** Compilar y ejecutar Helios como navegador funcional de una ventana con motor CEF real, barra lateral vertical nativa en `iced`/`wgpu` y navegación básica estable en macOS (Apple Silicon) y Windows.

**Entregables concretos:**
- Workspace completo configurado (`apps/helios`, `apps/helios-helper`, `crates/helios-{core,cef,shield,storage,ui}`).
- Script `scripts/fetch-cef.py` con descarga reproducible y verificación SHA-256 de CEF para `macosarm64` y `windows64`, más `scripts/bundle-macos.sh` generando la estructura oficial de `Helios.app` con sus `Helios Helper*.app`.
- Integración de `external_message_pump = true` entre `iced`/`winit` y CEF (`OnScheduleMessagePumpWork` + `cef_do_message_loop_work`).
- Hosting nativo de `CefBrowser` como vista hija (`NSView` en macOS, `HWND` en Windows) sincronizada con el rectángulo de viewport calculado por `helios-ui`.
- Endurecimiento inicial en `OnBeforeCommandLineProcessing` (cero telemetría Chromium) y apertura de DevTools nativos (`ShowDevTools`).
- Barra lateral vertical funcional: crear/cerrar/cambiar pestañas, barra de dirección, navegación atrás/adelante/recargar y título/favicon en vivo.

**Criterio de verificación de fase:**
- `cargo test --workspace` en verde.
- Compilación y ejecución real en macOS Apple Silicon y Windows 11.
- Navegación verificada en sitios pesados (YouTube con video 60fps, WebGL aquarium, GitHub) con redimensionado fluido de ventana sin artefactos ni fugas de procesos `helios-helper` al cerrar la app.

---

### Fase 2 — Contenedores Aislados (`CefRequestContext`) y Persistencia SQLite

**Objetivo:** Implementar Espacios de trabajo con aislamiento criptográfico y de almacenamiento real por Contenedor, respaldados por SQLite (`WAL` + `FTS5`) con restauración completa de sesiones.

**Entregables concretos:**
- `crates/helios-storage`: esquema SQLite, migraciones automáticas, actor escritor asíncrono, pool de lectura y tabla virtual `history_fts` (`FTS5`).
- `ContainerContextManager` en `crates/helios-cef`: creación y gestión de `CefRequestContext` independientes bajo `<root_cache_path>/containers/<uuid>` y soporte para contenedores efímeros en RAM (`cache_path = ""`).
- Control de fugas en `OnBeforePopup`, `CefDownloadHandler` y preferencias por contexto (`OnRequestContextInitialized`).
- UI de Espacios y Contenedores en `helios-ui`: cambio instantáneo de Espacio en la barra lateral, badge de color por contenedor, creación/eliminación segura de contenedores (con borrado físico de su directorio tras cerrar sus pestañas).
- Restauración de sesión al reiniciar Helios (Espacios, pestañas fijadas y pestañas abiertas con su `ContainerId` intacto).

**Criterio de verificación de fase:**
- Test de integración automatizado + verificación manual en vivo: iniciar sesión en dos cuentas distintas del mismo servicio (ej. GitHub o un servidor local de pruebas de cookies/`localStorage`/`IndexedDB`) en dos pestañas de distintos contenedores; confirmar 0% de cruce de cookies/storage tras recarga y reinicio completo de la aplicación.
- Confirmar que al cerrar un contenedor efímero no se escribe ningún archivo en `profiles/containers/` y su estado desaparece al abrir otro contenedor efímero.
- Búsqueda FTS5 sobre 50,000 entradas sintéticas de historial respondiendo en < 10 ms.

---

### Fase 3 — Helios Shield (`adblock-rust` Nativo) y Filtrado Cosmético

**Objetivo:** Activar el bloqueo de anuncios, trackers y telemetría a nivel de red en `TID_IO` antes de emitir paquetes, con recarga lock-free de listas, saneamiento de URLs y ocultación cosmética en el renderer.

**Entregables concretos:**
- `crates/helios-shield`: integración completa de `adblock-rust`, serialización binaria en disco del motor compilado para arranque < 30 ms, y descarga/actualización en segundo plano de listas (EasyList, EasyPrivacy, uBlock) con `ArcSwap::store`.
- `HeliosResourceRequestHandler` conectado tanto a `CefRequestHandler` como a `CefRequestContextHandler` (cubriendo frames, XHR/fetch, beacons y Service Workers).
- Re-evaluación en `OnResourceRedirect`, soporte para recursos *surrogate* (`noopjs`) y limpieza de parámetros de tracking (`utm_*`, `fbclid`, `gclid`).
- Canal IPC `helios.shield.inject_css` entre `apps/helios` y `apps/helios-helper` para inyección de reglas cosméticas sin romper páginas.
- Panel de Shield en `helios-ui`: contador en tiempo real de elementos bloqueados por pestaña, inspección rápida de dominios bloqueados y toggle de excepción por dominio/contenedor persistido en `helios-storage`.

**Criterio de verificación de fase:**
- Prueba empírica con proxy/captura local (o servidor de pruebas con scripts tracker/beacon): verificar que los requests bloqueados devuelven `RV_CANCEL` y **0 paquetes** salen hacia los hosts bloqueados.
- Benchmark de latencia en `helios-shield`: p99 de `evaluate()` < 150 µs en evaluación concurrente.
- Prueba real en portales de noticias densos en publicidad y en `d3ward.github.io/toolz/adblock` alcanzando > 95% de bloqueo sin bloquear el hilo UI ni provocar recargas rotas.

---

### Fase 4 — Vista Dividida (Split View), Barra de Comandos, Translucidez Nativa y Gestión de Memoria

**Objetivo:** Completar el acabado de producto al nivel de Zed/Obsidian/Brave: vista dividida multi-panel, barra de comandos flotante sobre CEF, materiales nativos de macOS/Windows y suspensión inteligente de pestañas.

**Entregables concretos:**
- **Vista Dividida (Split View):** Árbol binario de paneles (`SplitNode`) en `helios-core` y divisor arrastrable en `helios-ui` que actualiza en tiempo real los rectángulos de múltiples `CefBrowser` simultáneos (incluyendo pestañas de diferentes Contenedores lado a lado).
- **Barra de Comandos (`Cmd+K` / `Ctrl+K`):** Ventana overlay nativa (`NSPanel` en macOS, `WS_POPUP` layered `HWND` en Windows) flotando sobre cualquier contenido WebGL/DRM, alimentada por `CommandRegistry` + búsqueda fuzzy (`nucleo-matcher`) unificando pestañas abiertas, Espacios, historial `FTS5` y acciones del navegador.
- **Translucidez y Acabado Nativo:** `NSVisualEffectView` detrás de `wgpu` transparente en macOS (Apple Silicon) y Mica/Acrylic en Windows 11, con diseño coherente de tema oscuro/claro, atajos de teclado globales interceptados antes de CEF (`CefKeyboardHandler::OnPreKeyEvent`) y barra de título integrada.
- **Suspensión Automática de Pestañas (`TabSuspender`):** Descarga automática de renderers inactivos liberando RAM, con estado visual atenuado en la barra lateral y recarga transparente en el mismo `ContainerId` al seleccionarlos.
- **Empaquetado de Producción:** Builds Release con LTO, generación de `.dmg` firmado/notarizable en macOS y instalador `.msi`/`.exe` en Windows, verificados de extremo a extremo.

**Criterio de verificación de fase:**
- Abrir 2 pestañas de distintos Contenedores en Split View, arrastrar el divisor a 60fps/120fps sin parpadeo y abrir la Barra de Comandos encima de un canvas WebGL/video activo confirmando z-order perfecto y respuesta < 16 ms.
- Abrir 25 pestañas reales, disparar la política de suspensión y verificar mediante monitor de procesos del SO la reducción efectiva de memoria residente (RSS) de los subprocesos renderer, seguido de restauración íntegra de sesión al reactivar pestañas.
- Verificación visual en macOS Apple Silicon (translucidez real del fondo del escritorio a través de la barra lateral) y Windows 11 (Mica/Acrylic y DPI scaling al 100%, 150% y 200%).
