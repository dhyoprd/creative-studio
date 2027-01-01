//! The desktop app: the workspace on the device `studio-render` owns
//! (ADR-0011). eframe is handed that device and never creates its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupExisting};
use studio_core::{Engine, MediaReader};
use studio_media::{Decoding, Reader};
use studio_render::{RenderError, SharedDevice, TextureRegistry, shared_device_for};
use studio_ui::{NativeDialogs, Workspace};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;
use winit::window::{Window, WindowId};

/// The name eframe files the user's UI state under.
const APP: &str = "creative-studio";

/// How eframe and the headless UI tests are given `studio-render`'s device.
pub fn wgpu_setup(gpu: SharedDevice) -> WgpuSetup {
    WgpuSetup::Existing(WgpuSetupExisting {
        instance: gpu.instance,
        adapter: gpu.adapter,
        device: gpu.device,
        queue: gpu.queue,
    })
}

/// What the window reads the pictures with that it draws by itself.
pub fn media_reader() -> Arc<dyn MediaReader> {
    Arc::new(Reader::new(Decoding::Software))
}

/// Why the desktop app could not run.
#[derive(Debug, thiserror::Error)]
pub enum DesktopError {
    #[error("the window system failed: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    #[error("cannot open a window: {0}")]
    Window(#[from] winit::error::OsError),
    #[error(transparent)]
    Gpu(#[from] RenderError),
    #[error("the workspace window never opened; the log says why")]
    NeverOpened,
}

/// Opens the workspace as a client of `engine`, showing the previews the
/// engine sends to `previews`, and returns once its window is closed.
pub fn run(engine: Engine, previews: Arc<TextureRegistry>) -> Result<(), DesktopError> {
    let mut event_loop = EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    let gpu = device_for_a_window(&mut event_loop)?;
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Creative Studio")
            .with_app_id(APP)
            .with_inner_size([1280.0, 800.0]),
        wgpu_options: WgpuConfiguration {
            wgpu_setup: wgpu_setup(gpu),
            ..Default::default()
        },
        ..Default::default()
    };
    let opened = Arc::new(AtomicBool::new(false));
    let created = opened.clone();
    let mut app = eframe::create_native(
        APP,
        options,
        Box::new(move |cc| {
            created.store(true, Ordering::Relaxed);
            Ok(Box::new(Workspace::new(
                cc,
                engine,
                previews,
                media_reader(),
                Box::new(NativeDialogs),
            )))
        }),
        &event_loop,
    );
    event_loop.run_app_on_demand(&mut app)?;
    // eframe only logs why it gave up. A failure to open shows as the
    // workspace never being made; a later one is in the log alone.
    if opened.load(Ordering::Relaxed) {
        Ok(())
    } else {
        Err(DesktopError::NeverOpened)
    }
}

/// `studio-render`'s device on an adapter that can present to this desktop's
/// windows, found with a hidden one before eframe starts.
fn device_for_a_window(
    event_loop: &mut EventLoop<eframe::UserEvent>,
) -> Result<SharedDevice, DesktopError> {
    let mut probe = Probe(None);
    event_loop.run_app_on_demand(&mut probe)?;
    probe.0.unwrap_or(Err(DesktopError::NeverOpened))
}

/// Opens the device against a hidden window, then exits the loop.
struct Probe(Option<Result<SharedDevice, DesktopError>>);

impl ApplicationHandler<eframe::UserEvent> for Probe {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let hidden = Window::default_attributes().with_visible(false);
        self.0 = Some(
            event_loop
                .create_window(hidden)
                .map_err(DesktopError::from)
                .and_then(|window| Ok(shared_device_for(Arc::new(window))?)),
        );
        event_loop.exit();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}
