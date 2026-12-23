use crate::{
    runtime::{self, Device, Paths, Platform},
    view::{App, WindowAction},
    Error, Result,
};
use cokencio_storage::{
    drive::{NativeVault, TokenVault},
    ingest::{Clipboard, NativeClipboard},
};
use eframe::egui::{self, ViewportCommand};
use interprocess::local_socket::{prelude::*, GenericNamespaced, ListenerOptions, Stream};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, TrayIconBuilder,
};

#[derive(Default)]
struct DesktopDevice {
    clipboard: Arc<NativeClipboard>,
    writer: Mutex<Option<arboard::Clipboard>>,
}

impl Device for DesktopDevice {
    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.clipboard.clone()
    }

    fn vault(&self) -> Arc<dyn TokenVault> {
        Arc::new(NativeVault::new("Cokencio".into(), "Google Drive".into()))
    }

    fn oauth_secret_vault(&self, client_id: &str) -> Option<Arc<dyn TokenVault>> {
        Some(Arc::new(NativeVault::new(
            "Cokencio".into(),
            format!("Cliente OAuth {client_id}"),
        )))
    }

    fn bundled_oauth_client(&self) -> Option<PathBuf> {
        let path = std::env::current_exe()
            .ok()?
            .with_file_name("client_secret_cokencio.json");
        path.is_file().then_some(path)
    }

    fn managed_oauth_vault(&self, client_id: &str) -> Option<Arc<dyn TokenVault>> {
        Some(Arc::new(NativeVault::new(
            "Cokencio".into(),
            format!("Drive de Cokencio {client_id}"),
        )))
    }

    fn open_url(&self, url: &url::Url) -> Result<()> {
        webbrowser::open(url.as_str()).map_err(Error::from)
    }

    fn copy(&self, text: &str, html: Option<&str>) -> Result<()> {
        // Keep the clipboard provider alive so X11 can serve paste requests.
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| Error::Platform("Portapapeles ocupado.".into()))?;
        if guard.is_none() {
            *guard = Some(
                arboard::Clipboard::new().map_err(|error| Error::Platform(error.to_string()))?,
            );
        }
        let Some(clipboard) = guard.as_mut() else {
            return Err(Error::Platform("Portapapeles no disponible.".into()));
        };
        if let Some(html) = html {
            if clipboard.set_html(html, Some(text)).is_ok() {
                return Ok(());
            }
        }
        clipboard
            .set_text(text)
            .map_err(|error| Error::Platform(error.to_string()))
    }
}

pub(crate) fn paths() -> Result<Paths> {
    let data = std::env::var_os("COKENCIO_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            directories::ProjectDirs::from("mx", "Cokencio", "Cokencio")
                .map(|dirs| dirs.data_dir().to_owned())
        })
        .ok_or_else(|| {
            Error::Platform("No se encontró el directorio de datos del usuario.".into())
        })?;
    let defaults = if let Some(path) = std::env::var_os("COKENCIO_DEFAULTS_DIR") {
        PathBuf::from(path)
    } else {
        let exe = std::env::current_exe()?;
        exe.ancestors()
            .skip(1)
            .chain(std::env::current_dir()?.ancestors())
            .map(|p| p.join("defaults"))
            .find(|path| path.join("config.example.json").is_file())
            .unwrap_or_else(|| PathBuf::from("defaults"))
    };
    Ok(Paths { data, defaults })
}

#[derive(Default)]
struct WindowWake {
    context: Option<egui::Context>,
    #[cfg(target_os = "linux")]
    x11: Option<Arc<x11_tray::Window>>,
    #[cfg(target_os = "windows")]
    hwnd: Option<std::num::NonZeroIsize>,
}

type Wake = Arc<Mutex<WindowWake>>;

#[cfg(target_os = "linux")]
mod x11_tray {
    use super::{Duration, Error, Mutex, Result};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::sync::Arc;
    use x11rb::{
        connection::Connection,
        protocol::xproto::{ConnectionExt, EventMask, UnmapNotifyEvent, UNMAP_NOTIFY_EVENT},
        rust_connection::RustConnection,
    };

    #[derive(PartialEq)]
    enum Visibility {
        Managed,
        Withdrawn,
        Restoring,
    }

    pub(super) struct Window {
        connection: RustConnection,
        root: u32,
        id: u32,
        wm_state: u32,
        visibility: Mutex<Visibility>,
    }

    impl Window {
        pub(super) fn watch(cc: &eframe::CreationContext<'_>) -> Result<Option<Arc<Self>>> {
            let handle = cc.window_handle().map_err(platform)?;
            let id = match handle.as_raw() {
                RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).map_err(platform)?,
                RawWindowHandle::Xcb(handle) => handle.window.get(),
                _ => return Ok(None),
            };
            let (connection, screen) = x11rb::connect(None).map_err(platform)?;
            let root = connection.setup().roots[screen].root;
            let wm_state = connection
                .intern_atom(false, b"WM_STATE")
                .map_err(platform)?
                .reply()
                .map_err(platform)?
                .atom;
            let window = Arc::new(Self {
                connection,
                root,
                id,
                wm_state,
                visibility: Mutex::new(Visibility::Managed),
            });
            let owner = Arc::downgrade(&window);
            std::thread::Builder::new()
                .name("cokencio-x11-tray".into())
                .spawn(move || {
                    while let Some(window) = owner.upgrade() {
                        if window.withdraw_if_iconic().is_err() {
                            break;
                        }
                        drop(window);
                        std::thread::sleep(Duration::from_millis(180));
                    }
                })?;
            Ok(Some(window))
        }

        fn withdraw_if_iconic(&self) -> Result<()> {
            let mut visibility = self.visibility.lock().map_err(platform)?;
            if *visibility == Visibility::Withdrawn {
                return Ok(());
            }
            let state = self
                .connection
                .get_property(false, self.id, self.wm_state, self.wm_state, 0, 2)
                .map_err(platform)?
                .reply()
                .map_err(platform)?;
            let iconic = state.value32().and_then(|mut values| values.next()) == Some(3);
            if !iconic {
                *visibility = Visibility::Managed;
            } else if *visibility == Visibility::Managed {
                self.connection
                    .unmap_window(self.id)
                    .map_err(platform)?
                    .check()
                    .map_err(platform)?;
                // An iconic window can already be unmapped. Notify the window manager explicitly.
                self.connection
                    .send_event(
                        false,
                        self.root,
                        EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                        UnmapNotifyEvent {
                            response_type: UNMAP_NOTIFY_EVENT,
                            sequence: 0,
                            event: self.root,
                            window: self.id,
                            from_configure: false,
                        },
                    )
                    .map_err(platform)?
                    .check()
                    .map_err(platform)?;
                *visibility = Visibility::Withdrawn;
            }
            Ok(())
        }

        pub(super) fn restore(&self) -> Result<()> {
            let mut visibility = self.visibility.lock().map_err(platform)?;
            if *visibility == Visibility::Withdrawn {
                self.connection
                    .map_window(self.id)
                    .map_err(platform)?
                    .check()
                    .map_err(platform)?;
                *visibility = Visibility::Restoring;
            }
            Ok(())
        }
    }

    fn platform(error: impl std::fmt::Display) -> Error {
        Error::Platform(format!("Bandeja de X11: {error}"))
    }
}

fn instance(data: &Path, wake: Wake) -> Result<Option<mpsc::Receiver<()>>> {
    cokencio_storage::ExternalFiles::prepare_directory(data)?;
    let mut hasher = DefaultHasher::new();
    // The profile directory is canonical to make symlinked launch paths agree.
    std::fs::canonicalize(data)?.hash(&mut hasher);
    let name = format!("cokencio-{:016x}", hasher.finish());
    let socket = name.as_str().to_ns_name::<GenericNamespaced>()?;
    let listener = match ListenerOptions::new().name(socket).create_sync() {
        Ok(listener) => listener,
        Err(error)
            if error.kind() == io::ErrorKind::AddrInUse
                || (cfg!(target_os = "windows")
                    && error.kind() == io::ErrorKind::PermissionDenied) =>
        {
            for _ in 0..20 {
                let socket = name.as_str().to_ns_name::<GenericNamespaced>()?;
                match Stream::connect(socket) {
                    Ok(_) => return Ok(None),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
            return Err(Error::Platform("La instancia activa no respondió.".into()));
        }
        Err(error) => return Err(error.into()),
    };
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("cokencio-ipc".into())
        .spawn(move || {
            for connection in listener.incoming() {
                if connection.is_err() {
                    break;
                }
                match tx.try_send(()) {
                    Ok(()) | Err(mpsc::TrySendError::Full(())) => show_window(&wake),
                    Err(mpsc::TrySendError::Disconnected(())) => break,
                }
            }
        })?;
    Ok(Some(rx))
}

fn show_window(wake: &Wake) {
    if let Ok(context) = wake.lock() {
        #[cfg(target_os = "linux")]
        if let Some(window) = &context.x11 {
            if let Err(error) = window.restore() {
                eprintln!("{error}");
            }
        }
        #[cfg(target_os = "windows")]
        if let Some(hwnd) = context.hwnd {
            restore_windows_window(hwnd);
        }
        if let Some(ctx) = context.context.as_ref() {
            for command in [
                ViewportCommand::Visible(true),
                ViewportCommand::Minimized(false),
                ViewportCommand::Focus,
            ] {
                ctx.send_viewport_cmd(command);
            }
            ctx.request_repaint();
        }
    }
}

#[cfg(target_os = "windows")]
fn restore_windows_window(hwnd: std::num::NonZeroIsize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, IsIconic, ShowWindowAsync, SW_RESTORE, SW_SHOW,
    };

    let hwnd = hwnd.get() as windows_sys::Win32::Foundation::HWND;
    let mut owner = 0;
    // A hidden eframe window may not receive redraws. Post the restore to its OS message queue.
    // Safety: the handle was obtained from eframe and must still belong to this process.
    unsafe {
        if GetWindowThreadProcessId(hwnd, &mut owner) != 0 && owner == std::process::id() {
            let command = if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            ShowWindowAsync(hwnd, command);
        }
    }
}

fn logo() -> Vec<u8> {
    let mut pixels = Vec::with_capacity(48 * 48 * 4);
    for y in 0..48 {
        for x in 0..48 {
            let glyph =
                (14..34).contains(&x) && (9..39).contains(&y) && (x < 20 || !(16..32).contains(&y));
            pixels.extend(if glyph {
                [85, 226, 173, 255]
            } else {
                [22, 40, 39, 255]
            });
        }
    }
    pixels
}

use tray_icon::TrayIconEvent;

enum TrayEvent {
    Show,
    Quit,
}

fn tray(wake: Wake) -> Result<impl FnMut() -> WindowAction> {
    let menu = Menu::new();
    let show = MenuItem::new("Mostrar Cokencio", true, None);
    let quit = MenuItem::new("Salir completamente", true, None);
    for item in [&show, &quit] {
        menu.append(item)
            .map_err(|error| Error::Platform(error.to_string()))?;
    }
    let icon =
        Icon::from_rgba(logo(), 48, 48).map_err(|error| Error::Platform(error.to_string()))?;
    let tray = TrayIconBuilder::new()
        .with_tooltip("Cokencio")
        .with_icon(icon)
        .with_menu_on_left_click(false)
        .with_menu(Box::new(menu))
        .build()
        .map_err(|error| Error::Platform(error.to_string()))?;
    let (sender, receiver) = mpsc::channel();
    let show_id = show.id().clone();
    let quit_id = quit.id().clone();
    let on_menu = sender.clone();
    let menu_wake = wake.clone();
    let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == show_id {
            let _ = on_menu.send(TrayEvent::Show);
            show_window(&menu_wake);
        } else if event.id == quit_id {
            let _ = on_menu.send(TrayEvent::Quit);
            if let Ok(context) = menu_wake.lock() {
                if let Some(ctx) = context.context.as_ref() {
                    ctx.request_repaint();
                }
            }
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            }
        ) {
            let _ = sender.send(TrayEvent::Show);
            show_window(&wake);
        }
    }));
    Ok(move || {
        let _ = &tray;
        let mut result = WindowAction::default();
        while let Ok(event) = receiver.try_recv() {
            match event {
                TrayEvent::Show => result.show = true,
                TrayEvent::Quit => result.quit = true,
            }
        }
        result
    })
}

pub fn run() -> Result<()> {
    let paths = paths()?;
    let wake = Arc::new(Mutex::new(WindowWake::default()));
    let Some(restore) = instance(&paths.data, wake.clone())? else {
        return Ok(());
    };
    let options = eframe::NativeOptions {
        #[cfg(target_os = "linux")]
        event_loop_builder: Some(Box::new(|builder| {
            // Wayland's window API cannot withdraw and remap an existing window.
            if std::env::var_os("DISPLAY").is_some() {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11();
            }
        })),
        viewport: egui::ViewportBuilder::default()
            .with_app_id("mx.cokencio.app")
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size([530.0, 420.0])
            .with_icon(egui::IconData {
                rgba: logo(),
                width: 48,
                height: 48,
            }),
        ..Default::default()
    };
    eframe::run_native(
        "Cokencio",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "windows")]
            let hwnd = {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};

                cc.window_handle()
                    .ok()
                    .and_then(|handle| match handle.as_raw() {
                        RawWindowHandle::Win32(handle) => Some(handle.hwnd),
                        _ => None,
                    })
            };
            if let Ok(mut context) = wake.lock() {
                context.context = Some(cc.egui_ctx.clone());
                #[cfg(target_os = "windows")]
                {
                    context.hwnd = hwnd;
                }
            }
            let ctx = cc.egui_ctx.clone();
            let channel = runtime::start(
                paths,
                Arc::new(DesktopDevice::default()),
                Platform::Desktop,
                move || ctx.request_repaint(),
            )?;
            let mut app = App::new(&cc.egui_ctx, channel, false);
            match tray(wake.clone()) {
                Ok(tray_events) => {
                    #[cfg(target_os = "linux")]
                    let hide_to_tray = match x11_tray::Window::watch(cc) {
                        Ok(Some(window)) => {
                            wake.lock().map(|mut wake| wake.x11 = Some(window)).is_ok()
                        }
                        Ok(None) => false,
                        Err(error) => {
                            app.notice(error);
                            false
                        }
                    };
                    #[cfg(target_os = "windows")]
                    let hide_to_tray = hwnd.is_some();
                    app.desktop(restore, tray_events, hide_to_tray);
                }
                Err(error) => {
                    app.notice(error);
                    app.desktop(restore, WindowAction::default, false);
                }
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| Error::Graphics(error.to_string()))
}
