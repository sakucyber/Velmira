//! Low-memory Win32 presentation for machines with expensive or missing GL
//! drivers. Input and clipboard handling use the same egui-winit integration
//! as eframe. The window owns a single DIB-sized surface and the active textures.
pub(crate) mod raster;

use eframe::egui::{self, ViewportCommand, ViewportId};
use raster::Surface;
use std::{
    error::Error,
    time::{Duration, Instant},
};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, ReleaseDC, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{Window, WindowId},
};

type Draw = Box<dyn FnMut(&egui::Context)>;

// GDI has no swap interval. Bound continuous animations (including an idle
// spinner) to one frame per 60 Hz refresh, measured from the frame start.
const FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

pub fn run(
    build: impl FnOnce(egui::Context) -> Result<Draw, Box<dyn Error + Send + Sync>>,
) -> Result<(), Box<dyn Error>> {
    let mut builder = EventLoop::<Instant>::with_user_event();
    #[cfg(test)]
    winit::platform::windows::EventLoopBuilderExtWindows::with_any_thread(&mut builder, true);
    let events = builder.build()?;
    let proxy = events.create_proxy();
    let ctx = egui::Context::default();
    ctx.set_request_repaint_callback(move |info| {
        if let Some(due) = Instant::now().checked_add(info.delay) {
            let _ = proxy.send_event(due);
        }
    });
    let draw = build(ctx.clone()).map_err(|e| e.to_string())?;
    let mut host = Host {
        ctx,
        draw,
        ui: None,
        due: Some(Instant::now()),
        earliest: Instant::now(),
        error: None,
    };
    events.run_app(&mut host)?;
    if let Some(error) = host.error {
        return Err(error);
    }
    Ok(())
}

struct Host {
    ctx: egui::Context,
    draw: Draw,
    ui: Option<Desktop>,
    due: Option<Instant>,
    earliest: Instant,
    error: Option<Box<dyn Error>>,
}

struct Desktop {
    window: Window,
    state: egui_winit::State,
    surface: Surface,
    closing: bool,
    first: bool,
}

impl Host {
    fn repaint(&mut self, by: Instant) {
        self.due = Some(self.due.map_or(by, |earlier| earlier.min(by)));
    }

    fn redraw(&mut self, events: &ActiveEventLoop) {
        let Some(desktop) = &mut self.ui else { return };
        self.due = None;
        let window = &desktop.window;
        let size = window.inner_size();
        let mut input = desktop.state.take_egui_input(window);
        let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
        egui_winit::update_viewport_info(viewport, &self.ctx, window, desktop.first);
        if desktop.closing {
            viewport.events.push(egui::ViewportEvent::Close);
        }
        let started = Instant::now();
        self.earliest = started + FRAME_INTERVAL;
        let result = self.ctx.run(input, &mut self.draw);
        #[cfg(test)]
        let drawn = Instant::now();
        desktop
            .state
            .handle_platform_output(window, result.platform_output);
        if let Some(root) = result.viewport_output.get(&ViewportId::ROOT) {
            for command in &root.commands {
                match command {
                    ViewportCommand::CancelClose => desktop.closing = false,
                    ViewportCommand::Close => desktop.closing = true,
                    _ => {}
                }
            }
            self.due = Instant::now().checked_add(root.repaint_delay);
        }
        if desktop.closing {
            events.exit();
            return;
        }
        let jobs = self.ctx.tessellate(result.shapes, result.pixels_per_point);
        desktop.surface.paint(
            [size.width, size.height],
            result.pixels_per_point,
            jobs,
            result.textures_delta,
        );
        if size.width > 0 && size.height > 0 {
            present(window, &desktop.surface, [size.width, size.height]);
        }
        #[cfg(test)]
        if started.elapsed() > Duration::from_millis(60) {
            eprintln!(
                "slow frame {}x{} layout={}ms paint={}ms",
                size.width,
                size.height,
                drawn.duration_since(started).as_millis(),
                drawn.elapsed().as_millis()
            );
        }
        if desktop.first {
            if !cfg!(test) {
                window.set_visible(true);
            }
            desktop.first = false;
        }
    }
}

impl ApplicationHandler<Instant> for Host {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.ui.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("Velmira")
            .with_inner_size(LogicalSize::new(1280., 860.))
            .with_min_inner_size(LogicalSize::new(560., 460.))
            .with_visible(false)
            .with_active(!cfg!(test));
        let window = match events.create_window(attributes) {
            Ok(w) => w,
            Err(e) => {
                self.error = Some(Box::new(e));
                events.exit();
                return;
            }
        };
        let state = egui_winit::State::new(
            self.ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(4096),
        );
        self.ui = Some(Desktop {
            window,
            state,
            surface: Surface::default(),
            closing: false,
            first: true,
        });
        self.repaint(Instant::now());
    }
    fn user_event(&mut self, _: &ActiveEventLoop, deadline: Instant) {
        self.repaint(deadline);
    }
    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(ui) = &mut self.ui else { return };
        match event {
            WindowEvent::Destroyed => events.exit(),
            WindowEvent::CloseRequested => {
                ui.closing = true;
                self.redraw(events);
            }
            WindowEvent::RedrawRequested => self.redraw(events),
            _ => {
                if ui.state.on_window_event(&ui.window, &event).repaint {
                    self.repaint(Instant::now());
                }
            }
        }
    }
    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let now = Instant::now();
        if self.due.is_some_and(|time| time.max(self.earliest) <= now) {
            self.due = None;
            if let Some(ui) = &self.ui {
                if cfg!(test) || ui.first {
                    self.redraw(events);
                } else {
                    ui.window.request_redraw();
                }
            }
        }
        let control = self.due.map_or(ControlFlow::Wait, |when| {
            ControlFlow::WaitUntil(when.max(self.earliest))
        });
        events.set_control_flow(control);
    }
}

fn present(window: &Window, surface: &Surface, [w, h]: [u32; 2]) {
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as *mut std::ffi::c_void;
    let [width, height] = surface.size;
    // SAFETY: BITMAPINFO is a C POD. BI_RGB with 32 bits per pixel uses no
    // palette. A negative height selects the top-down rows used by Surface.
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width as i32;
    info.bmiHeader.biHeight = -(height as i32);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    debug_assert_eq!(width * height, surface.pixels.len());
    // SAFETY: the borrowed HWND is live on this thread, the contiguous pixel
    // slice is valid for the synchronous copy, and we release the DC here.
    unsafe {
        let dc = GetDC(hwnd);
        if !dc.is_null() {
            StretchDIBits(
                dc,
                0,
                0,
                w as i32,
                h as i32,
                0,
                0,
                width as i32,
                height as i32,
                surface.pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ReleaseDC(hwnd, dc);
        }
    }
}
