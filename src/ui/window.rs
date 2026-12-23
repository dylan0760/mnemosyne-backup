//! Windows can move the last presented frame without rendering the UI again.

use super::App;
use crate::util::APP_NAME;
use eframe::{EframeWinitApplication, UserEvent};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::WindowId;

pub(super) fn run(options: eframe::NativeOptions) -> Result<(), String> {
    let events = EventLoop::with_user_event()
        .build()
        .map_err(|e| e.to_string())?;
    let mut started = false;
    let app = eframe::create_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            let app = App::new(&cc.egui_ctx);
            started = true;
            Ok(Box::new(app))
        }),
        &events,
    );
    events
        .run_app(&mut WindowEvents(app))
        .map_err(|e| e.to_string())?;

    // eframe's external event loop exits normally even if graphics setup failed.
    if !started {
        return Err("Could not initialize the application window or graphics renderer.".into());
    }
    Ok(())
}

struct WindowEvents<'a>(EframeWinitApplication<'a>);

fn forward_to_eframe(event: &WindowEvent) -> bool {
    // egui-winit requests a full repaint on every Moved event. Waiting for
    // presentation on the window thread delays the next title-bar move.
    // Resizing, DPI changes, cursor movement and redraws have separate events.
    !matches!(event, WindowEvent::Moved(_))
}

impl ApplicationHandler<UserEvent> for WindowEvents<'_> {
    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if forward_to_eframe(&event) {
            self.0.window_event(events, id, event);
        }
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        self.0.new_events(events, cause);
    }

    fn resumed(&mut self, events: &ActiveEventLoop) {
        self.0.resumed(events);
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: UserEvent) {
        self.0.user_event(events, event);
    }

    fn device_event(&mut self, events: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.0.device_event(events, id, event);
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        self.0.about_to_wait(events);
    }

    fn suspended(&mut self, events: &ActiveEventLoop) {
        self.0.suspended(events);
    }

    fn exiting(&mut self, events: &ActiveEventLoop) {
        self.0.exiting(events);
    }

    fn memory_warning(&mut self, events: &ActiveEventLoop) {
        self.0.memory_warning(events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_window_moves_but_keep_pointer_input_and_repaints() {
        assert!(!forward_to_eframe(&WindowEvent::Moved((-10, 50).into())));
        assert!(forward_to_eframe(&WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: (10.0, 50.0).into(),
        }));
        assert!(forward_to_eframe(&WindowEvent::Resized((1024, 768).into())));
        assert!(forward_to_eframe(&WindowEvent::RedrawRequested));
        assert!(forward_to_eframe(&WindowEvent::CloseRequested));
    }
}
