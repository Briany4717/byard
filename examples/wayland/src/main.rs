//! Print the presentation clock id and follow the screens on Byard's connection.
#[cfg(target_os = "linux")]
mod clock {
    use byard::wayland::{
        ScreenInfo, WaylandContext, WaylandExtension,
        wayland_client::{Connection, Dispatch, QueueHandle},
        wayland_protocols::wp::presentation_time::client::wp_presentation::{self, WpPresentation},
    };

    pub struct Monitor;
    struct Clock;

    impl WaylandExtension for Monitor {
        fn connected(&mut self, cx: &mut WaylandContext<'_>) {
            let (globals, queue) = cx.own_queue::<Clock>();
            match globals.bind::<WpPresentation, _, _>(&queue.handle(), 1..=1, ()) {
                Ok(_) => cx.insert_queue(queue, Clock),
                Err(error) => eprintln!("Monitor: wp_presentation unavailable: {error}"),
            }
        }

        fn screens_changed(&mut self, _: &mut WaylandContext<'_>, screens: &[ScreenInfo]) {
            for screen in screens {
                println!("{} (scale {})", screen.name, screen.scale);
            }
        }
    }

    impl Dispatch<WpPresentation, ()> for Clock {
        fn event(
            _: &mut Self,
            _: &WpPresentation,
            event: wp_presentation::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wp_presentation::Event::ClockId { clk_id } = event {
                println!("Presentation clock id {clk_id}");
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), byard::ByardError> {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .wayland(clock::Monitor)
        .run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example requires Linux and a Wayland session.");
}
