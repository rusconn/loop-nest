// A GUI app: no console window behind it on Windows.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use slint::{ComponentHandle, ModelRc, Timer, VecModel};

use loop_nest_app::Controller;

mod geometry;
mod media;
mod notifier;
mod platform;
mod sync;
mod text_edit;
mod wire;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    platform::prepare();
    // The software renderer keeps the footprint small (measured
    // well below femtovg at this window size), and the scene is a
    // few hundred pixels of flat UI, so CPU rendering is cheap.
    let _ = platform::configure_backend(
        slint::BackendSelector::new()
            .backend_name("winit".to_owned())
            .renderer_name("software".to_owned()),
    )
    .select();

    let Some(controller) = Controller::start() else {
        eprintln!("loop-nest: could not determine the application directories");
        return Ok(());
    };
    let controller = Rc::new(RefCell::new(controller));
    let window = AppWindow::new()?;
    window
        .global::<Actions>()
        .set_ctrl_is_meta(cfg!(target_os = "macos"));
    {
        let controller = controller.borrow();
        let font = controller.font_config();
        window.set_ui_font_family(
            font.family
                .clone()
                .unwrap_or_else(|| platform::UI_FONT_FAMILY.to_owned())
                .into(),
        );
        #[allow(clippy::cast_possible_truncation)]
        window.set_ui_font_size(font.size as f32);
        #[allow(clippy::cast_possible_truncation)]
        window.set_ui_font_weight(font.weight as i32);
        window
            .global::<Icons>()
            .set_line(controller.ui_config().icon_style == "line");
    }

    platform::set_window_icon(&window);

    let restorer = geometry::wire_window_geometry(&window, &controller);

    let model = Rc::new(VecModel::from(sync::track_rows(&controller.borrow())));
    window.set_tracks(ModelRc::from(model.clone()));
    let notifier = notifier::Notifier::new();
    wire::wire_scroll_hide(&window);
    {
        let controller = controller.borrow();
        if !controller.notices().is_empty() {
            let text = controller
                .notices()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            notifier.show(&window, &text);
        }
    }
    sync::sync_transport(&window, &controller.borrow());

    let media = media::wire_media(&window, &controller, &notifier);
    let tick = Rc::new(sync::SyncTick {
        timer: Timer::default(),
        window: window.as_weak(),
        controller: controller.clone(),
        model: model.clone(),
        media,
        notifier: notifier.clone(),
        wake_pending: Arc::new(AtomicBool::new(false)),
    });

    {
        let wake_tick = tick.clone();
        tick.media.set_wake(Rc::new(move || wake_tick.run()));
    }
    sync::register_tick(tick.clone());
    controller
        .borrow_mut()
        .set_wake(sync::wake_fn(tick.wake_pending.clone()));
    wire::wire_transport(&window, &controller, &notifier, &tick);

    wire::wire_settings(&window, &controller, &notifier);

    wire::wire_openers(&window, &controller, &model, &notifier, &tick);

    wire::wire_search(&window, &controller, &model, &notifier, &tick);

    wire::wire_drop(&window, &controller, &model, &restorer, &tick);

    {
        let controller = controller.clone();
        let weak = window.as_weak();
        let restorer = restorer.clone();
        platform::on_terminate(move || {
            if !restorer.is_pending()
                && let Some(window) = weak.upgrade()
            {
                controller
                    .borrow_mut()
                    .set_window_geometry(geometry::current_window_geometry(&window));
            }
            controller.borrow_mut().flush_deferred();
        });
    }

    tick.run();
    let result = window.run();
    // Keyboard steps taken just before the quit still land.
    controller.borrow_mut().flush_deferred();
    result
}
