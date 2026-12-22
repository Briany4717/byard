//! DOM event listeners that are taken away with what they serve.

use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{AddEventListenerOptions, Event, EventTarget};

/// A listener, for as long as this is kept.
pub(crate) struct Listener {
    target: EventTarget,
    name: &'static str,
    call: Closure<dyn FnMut(Event)>,
}

impl Listener {
    /// Calls `heard` with every `name` event of `target`. `heard` may cancel
    /// it, so the browser waits for its answer before it scrolls.
    pub(crate) fn new<E: JsCast>(
        target: &EventTarget,
        name: &'static str,
        mut heard: impl FnMut(&E) + 'static,
    ) -> Self {
        let call = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            heard(event.unchecked_ref::<E>());
        });
        let options = AddEventListenerOptions::new();
        options.set_passive(false);
        // Fails only for a listener that is no function.
        let _ = target.add_event_listener_with_callback_and_add_event_listener_options(
            name,
            call.as_ref().unchecked_ref(),
            &options,
        );
        Self {
            target: EventTarget::clone(target),
            name,
            call,
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self
            .target
            .remove_event_listener_with_callback(self.name, self.call.as_ref().unchecked_ref());
    }
}
