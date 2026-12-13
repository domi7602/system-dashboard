//! Ein Fenster, ein Software-Puffer. Nur neue Daten, Interaktionen und
//! fällige egui-Timer wecken die Ereignisschleife.
use std::{
    error::Error,
    num::NonZeroU32,
    rc::Rc,
    time::{Duration, Instant},
};

use egui::{Context, ViewportBuilder, ViewportId};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowId},
};

use crate::app::DashboardApp;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn run(viewport: ViewportBuilder) -> Result<()> {
    let events = EventLoop::<Instant>::with_user_event().build()?;
    let proxy = events.create_proxy();
    let ctx = Context::default();
    ctx.set_request_repaint_callback(move |request| {
        if let Some(at) = Instant::now().checked_add(request.delay) {
            let _ = proxy.send_event(at);
        }
    });
    let mut runner = Runner {
        ctx,
        viewport,
        desktop: None,
        error: None,
        next: None,
        ready: Instant::now(),
    };
    events.run_app(&mut runner)?;
    runner.error.map_or(Ok(()), Err)
}

struct Desktop {
    app: DashboardApp,
    renderer: EguiSoftwareRender,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    input: egui_winit::State,
    window: Rc<Window>,
    hidden: bool,
}

impl Desktop {
    fn new(ctx: &Context, events: &ActiveEventLoop, viewport: &ViewportBuilder) -> Result<Self> {
        let window = Rc::new(egui_winit::create_window(ctx, events, viewport)?);
        let display = softbuffer::Context::new(window.clone())?;
        let surface = softbuffer::Surface::new(&display, window.clone())?;
        let input = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        window.request_redraw();
        Ok(Self {
            app: DashboardApp::new(ctx.clone()),
            renderer: EguiSoftwareRender::new(ColorFieldOrder::Bgra),
            surface,
            input,
            window,
            hidden: false,
        })
    }

    fn paint(&mut self, ctx: &Context) -> Result<()> {
        let window = &self.window;
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        let mut input = self.input.take_egui_input(window);
        let info = input.viewports.entry(ViewportId::ROOT).or_default();
        egui_winit::update_viewport_info(info, ctx, window, false);
        let mut out = ctx.run_ui(input, |ui| self.app.ui(ui));
        self.input
            .handle_platform_output(window, out.platform_output);
        let meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
        self.surface.resize(w, h)?;
        let mut buffer = self.surface.buffer_mut()?;
        let mut target = BufferMutRef::new(
            bytemuck::cast_slice_mut(&mut buffer),
            w.get() as usize,
            h.get() as usize,
        );
        self.renderer.render(
            &mut target,
            &meshes,
            &out.textures_delta,
            out.pixels_per_point,
        );
        // Wayland liefert für verdeckte Fenster keinen weiteren Frame-Callback.
        window.pre_present_notify();
        buffer.present()?;
        if let Some(viewport) = out.viewport_output.remove(&ViewportId::ROOT) {
            let info = self
                .input
                .egui_input_mut()
                .viewports
                .entry(ViewportId::ROOT)
                .or_default();
            egui_winit::process_viewport_commands(
                ctx,
                info,
                viewport.commands,
                window,
                &mut Vec::new(),
            );
        }
        Ok(())
    }
}

struct Runner {
    ctx: Context,
    viewport: ViewportBuilder,
    desktop: Option<Desktop>,
    error: Option<Box<dyn Error>>,
    next: Option<Instant>,
    ready: Instant,
}

impl ApplicationHandler<Instant> for Runner {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.desktop.is_none() {
            match Desktop::new(&self.ctx, events, &self.viewport) {
                Ok(desktop) => self.desktop = Some(desktop),
                Err(err) => {
                    self.error = Some(err);
                    events.exit();
                }
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, at: Instant) {
        self.next = Some(self.next.map_or(at, |old| old.min(at)));
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(d) = &mut self.desktop else {
            return;
        };
        let response = d.input.on_window_event(&d.window, &event);
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::Occluded(hidden) => {
                d.hidden = hidden;
                d.app.configure_collection(hidden);
                if !hidden {
                    self.next = Some(Instant::now());
                }
            }
            WindowEvent::RedrawRequested if !d.hidden => {
                self.next = None;
                self.ready = Instant::now() + Duration::from_secs_f64(1. / 60.);
                if let Err(err) = d.paint(&self.ctx) {
                    self.error = Some(err);
                    events.exit();
                }
            }
            _ if response.repaint => self.next = Some(Instant::now()),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let mut flow = ControlFlow::Wait;
        if let (Some(d), Some(next)) = (&self.desktop, self.next) {
            let at = next.max(self.ready);
            if !d.hidden && at > Instant::now() {
                flow = ControlFlow::WaitUntil(at);
            } else {
                self.next = None;
                if !d.hidden {
                    d.window.request_redraw();
                }
            }
        }
        events.set_control_flow(flow);
    }
}
