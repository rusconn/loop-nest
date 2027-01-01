use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use slint::{ComponentHandle, Timer, TimerMode};

use loop_nest_app::Controller;
use loop_nest_store::WindowGeometry;

use crate::{Actions, AppWindow};

// Restores the saved window geometry and saves the final one
// when the window closes (the periodic sync saves it too, so a
// crash loses at most the last moments).
pub(crate) fn wire_window_geometry(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
) -> PositionRestorer {
    // Closing while playing would cut the queued audio
    // mid-sample and click: pause first (the consumer fades
    // out), give the device buffers time to drain,
    // and only then quit. The window stays up for those
    // tens of milliseconds, which reads as instant.
    let close_timer = Rc::new(Timer::default());
    // One close path for the OS close request and the quit
    // shortcut (the window has no close button): the
    // shortcut cannot just hide the window, so it quits
    // the event loop outright when nothing is playing.
    let close = {
        let controller = controller.clone();
        let weak = window.as_weak();
        Rc::new(move |quit: bool| {
            if let Some(window) = weak.upgrade() {
                controller
                    .borrow_mut()
                    .set_window_geometry(current_window_geometry(&window));
            }
            if controller.borrow().is_playing() {
                controller.borrow_mut().pause();
                close_timer.start(TimerMode::SingleShot, Duration::from_millis(60), || {
                    let _ = slint::quit_event_loop();
                });
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            if quit {
                let _ = slint::quit_event_loop();
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            slint::CloseRequestResponse::HideWindow
        })
    };
    window.window().on_close_requested({
        let close = close.clone();
        move || close(false)
    });
    window.global::<Actions>().on_quit(move || {
        close(true);
    });
    window.global::<Actions>().on_start_window_move({
        let weak = window.as_weak();
        move || {
            use slint::winit_030::WinitWindowAccessor;

            if let Some(window) = weak.upgrade() {
                window.window().with_winit_window(|winit_window| {
                    let _ = winit_window.drag_window();
                });
            }
        }
    });

    let restorer = PositionRestorer {
        pending: Rc::new(Cell::new(None)),
    };
    let Some(geometry) = controller.borrow().window_geometry() else {
        return restorer;
    };
    window
        .window()
        .set_size(slint::LogicalSize::new(geometry.width, geometry.height));
    restorer.pending.set(Some(geometry));

    // The position must be set once the window exists: before
    // that it follows the creation attributes, whose macOS
    // convention is the content area's corner rather than the
    // frame's the saved geometry uses. Two triggers race to
    // place it, both before the first frame is presented:
    // the rendering notifier, and the winit event filter
    // (see main's wire_drop) — the software renderer never
    // calls the notifier, so it relies on the filter alone.
    let weak = window.as_weak();
    let pending = restorer.pending.clone();
    let notifier = move |state: slint::RenderingState, _: &slint::GraphicsAPI<'_>| {
        if !matches!(state, slint::RenderingState::BeforeRendering) {
            return;
        }
        if let Some(geometry) = pending.take()
            && let Some(window) = weak.upgrade()
        {
            restore_position(window.window(), &geometry);
        }
    };
    let _ = window.window().set_rendering_notifier(notifier);
    restorer
}

/// One-shot placement of the restored window position, shared
/// by the rendering notifier and the winit event filter.
#[derive(Clone)]
pub(crate) struct PositionRestorer {
    pending: Rc<Cell<Option<WindowGeometry>>>,
}

impl PositionRestorer {
    pub(crate) fn place(&self, window: &slint::Window) {
        if let Some(geometry) = self.pending.take() {
            restore_position(window, &geometry);
        }
    }
}

/// Place the window at its saved position, unless that position
/// is (nearly) off every connected monitor: a display unplugged
/// since the position was saved must not strand the window where
/// it cannot be grabbed. The size is restored either way.
fn restore_position(window: &slint::Window, geometry: &WindowGeometry) {
    if position_visible(window, geometry) {
        window.set_position(slint::LogicalPosition::new(geometry.x, geometry.y));
    }
}

/// Whether the saved window rect overlaps some connected monitor
/// by a usable margin. Without a winit window there is nothing
/// to check against, so the position is kept.
fn position_visible(window: &slint::Window, geometry: &WindowGeometry) -> bool {
    use slint::winit_030::WinitWindowAccessor;

    let Some(monitors) = window.with_winit_window(|winit_window| {
        winit_window
            .available_monitors()
            .map(|monitor| {
                let scale = monitor.scale_factor();
                let position = monitor.position();
                let size = monitor.size();
                (
                    f64::from(position.x) / scale,
                    f64::from(position.y) / scale,
                    f64::from(size.width) / scale,
                    f64::from(size.height) / scale,
                )
            })
            .collect::<Vec<_>>()
    }) else {
        return true;
    };
    let (x, y) = (f64::from(geometry.x), f64::from(geometry.y));
    let right = x + f64::from(geometry.width);
    let bottom = y + f64::from(geometry.height);
    monitors.iter().any(|&(mx, my, mw, mh)| {
        right.min(mx + mw) - x.max(mx) >= 48.0 && bottom.min(my + mh) - y.max(my) >= 48.0
    })
}

pub(crate) fn current_window_geometry(window: &AppWindow) -> WindowGeometry {
    // The window reports physical pixels; the saved geometry is
    // logical, so it does not depend on the display's scale.
    let scale = window.window().scale_factor();
    let position = window.window().position().to_logical(scale);
    let size = window.window().size().to_logical(scale);
    WindowGeometry {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    }
}
