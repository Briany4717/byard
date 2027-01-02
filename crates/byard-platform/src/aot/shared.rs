//! Adapter for a generated model. Window runtimes own their input state and
//! select the shared model only for the duration of a synchronous call.
use super::{
    Column, Delivery, Details, FontTable, Input, KeyModifiers, Look, MemoryPressure, Order, Target,
    Touch, Turn, Update, View, Window, WindowProgram, contract::Interface,
};
use byard_core::SurfaceSpec;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

/// Implemented by generated modules with explicit windows.
pub trait WindowModel: View {
    /// Whether to request the layer shell before any roots are mounted.
    const HAS_PANELS: bool = false;
    /// Deliver a screen connection, disconnection or scale change.
    fn outputs(&mut self, _screens: &[byard_core::ScreenInfo]) -> Option<Update> {
        None
    }
    /// Enumerate window keys and opening attributes.
    fn roots(&self, visit: impl FnMut(usize, SurfaceSpec));
    /// Select a mounted root for the next draw or action.
    fn select(&mut self, key: usize);
}

struct State<V> {
    view: V,
    revision: u64,
}

/// A generated model shared by all its native windows.
pub struct SharedProgram<V>(Arc<Mutex<State<V>>>);

impl<V: WindowModel> SharedProgram<V> {
    /// Keep a single copy of all program variables and pending continuations.
    pub fn new(view: V) -> Self {
        Self(Arc::new(Mutex::new(State { view, revision: 0 })))
    }

    fn state(&self) -> MutexGuard<'_, State<V>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn changed<R>(&self, run: impl FnOnce(&mut V) -> R) -> R {
        let mut state = self.state();
        state.revision = state.revision.wrapping_add(1);
        run(&mut state.view)
    }
}

/// One window's local interaction state for a shared generated model.
pub struct Content<V> {
    program: SharedProgram<V>,
    key: usize,
    window: Window,
    touch: Touch,
    focus_path: Vec<Target>,
    offer: Option<(&'static str, String)>,
}

impl<V: WindowModel> WindowProgram for SharedProgram<V> {
    const HAS_PANELS: bool = V::HAS_PANELS;
    type Key = usize;
    type Content = Content<V>;
    fn outputs(&mut self, screens: &[byard_core::ScreenInfo]) {
        let mut state = self.state();
        if let Some(update) = state.view.outputs(screens) {
            super::Runtime::<V>::report_overflow(update.overflow);
            if update.changed {
                state.revision = state.revision.wrapping_add(1);
            }
        }
    }
    fn revision(&self) -> u64 {
        self.state().revision
    }
    fn windows(&self, mut visit: impl FnMut(usize, SurfaceSpec)) {
        // Release the model before mounting a window, which reads its fonts.
        let mut roots = Vec::new();
        self.state().view.roots(|key, spec| roots.push((key, spec)));
        for (key, spec) in roots {
            visit(key, spec);
        }
    }
    fn mount(&self, key: &usize) -> Content<V> {
        Content {
            program: SharedProgram(Arc::clone(&self.0)),
            key: *key,
            window: Window::default(),
            touch: Touch::default(),
            focus_path: Vec::new(),
            offer: None,
        }
    }
    fn close(&mut self, key: &usize) {
        let overflow = self.changed(|view| {
            view.select(*key);
            view.activate(*key, &Details::default())
        });
        super::Runtime::<V>::report_overflow(overflow);
    }
    fn next_wake(&self) -> Option<u64> {
        self.state().view.next_wake()
    }
    fn advance(&mut self, ms: u64) -> bool {
        let mut state = self.state();
        let Some(update) = state.view.advance(ms) else {
            return false;
        };
        super::Runtime::<V>::report_overflow(update.overflow);
        if update.changed {
            state.revision = state.revision.wrapping_add(1);
        }
        update.changed
    }
    fn open_item(&mut self, item: &byard_core::OpenItem) -> bool {
        let mut state = self.state();
        for update in super::open_item(&mut state.view, item)
            .into_iter()
            .flatten()
        {
            super::Runtime::<V>::report_overflow(update.overflow);
            if update.changed {
                state.revision = state.revision.wrapping_add(1);
            }
        }
        true
    }

    fn memory_pressure(&mut self, level: MemoryPressure) {
        let mut state = self.state();
        if let Some(update) = state.view.memory_pressure(level) {
            super::Runtime::<V>::report_overflow(update.overflow);
            if update.changed {
                state.revision = state.revision.wrapping_add(1);
            }
        }
    }
    fn contracts(&self) -> Vec<Interface> {
        self.state().view.contracts()
    }
    fn take_orders(&mut self) -> Vec<Order> {
        self.state().view.take_orders()
    }
    fn answer(&mut self, batch: Vec<Delivery>) {
        if let Some(update) = self.changed(|v| v.answer(batch)) {
            super::Runtime::<V>::report_overflow(update.overflow);
        }
    }
}

impl<V: WindowModel> Content<V> {
    fn select(&self, view: &mut V) {
        view.select(self.key);
        view.window(self.window);
        view.touched(self.touch);
        view.focus_path(&mut self.focus_path.iter().copied());
    }
    fn read<R>(&self, run: impl FnOnce(&mut V) -> R) -> R {
        let mut state = self.program.state();
        self.select(&mut state.view);
        run(&mut state.view)
    }
    fn action<R>(&self, run: impl FnOnce(&mut V) -> R) -> R {
        self.program.changed(|view| {
            self.select(view);
            run(view)
        })
    }
}

impl<V: WindowModel> View for Content<V> {
    fn take_init_overflow(&mut self) -> Option<Range<u32>> {
        self.program.state().view.take_init_overflow()
    }
    fn fonts(&self) -> FontTable {
        self.program.state().view.fonts()
    }
    fn draw(&self, column: &mut Column<'_>) {
        self.read(|v| v.draw(column));
    }
    fn context_menu(&self, owner: usize) -> Option<byard_core::menu::ContextMenuDesc> {
        self.read(|view| view.context_menu(owner))
    }
    fn native_result(
        &mut self,
        action: usize,
        value: byard_core::bridge::HostValue,
    ) -> Option<Update> {
        self.action(|view| view.native_result(action, value))
    }
    fn take_platform_commands(&mut self) -> Vec<super::PlatformCommand> {
        self.program.state().view.take_platform_commands()
    }
    fn menu_bar(&self) -> Option<byard_core::menu::MenuBarDesc> {
        self.read(|view| view.menu_bar())
    }
    fn look(&self) -> Look {
        self.program.state().view.look()
    }
    fn animates(&self) -> bool {
        self.program.state().view.animates()
    }
    fn window(&mut self, window: Window) -> Option<Update> {
        self.window = window;
        let mut state = self.program.state();
        state.view.select(self.key);
        state.view.window(window)
    }
    fn focus_path(&mut self, path: &mut dyn Iterator<Item = Target>) -> bool {
        let mut state = self.program.state();
        // Compare with this window's previous ancestors, even if another
        // window drew last. Views without selectors never consume the path.
        state.view.select(self.key);
        state.view.focus_path(&mut self.focus_path.iter().copied());
        self.focus_path.clear();
        state
            .view
            .focus_path(&mut path.inspect(|target| self.focus_path.push(*target)))
    }
    fn touched(&mut self, touch: Touch) -> bool {
        self.touch = touch;
        let mut state = self.program.state();
        state.view.select(self.key);
        state.view.touched(touch)
    }
    fn activate(&mut self, action: usize, details: &Details<'_>) -> Option<Range<u32>> {
        let (result, offer) = self.action(|v| (v.activate(action, details), v.take_drag_out()));
        if offer.is_some() {
            self.offer = offer;
        }
        result
    }
    fn input(&mut self, event: Input<'_>) -> Option<Range<u32>> {
        self.action(|v| v.input(event))
    }
    fn set_number(&mut self, control: usize, value: f64) -> Option<Range<u32>> {
        self.action(|v| v.set_number(control, value))
    }
    fn take_drag_out(&mut self) -> Option<(&'static str, String)> {
        self.offer.take()
    }
    fn pressed_slider(&mut self, control: Option<usize>) {
        self.program.state().view.pressed_slider(control);
    }
    fn turns(&mut self, moves: bool) {
        self.program.state().view.turns(moves);
    }
    fn turn(&mut self, id: usize, turn: Turn) -> Option<Update> {
        self.action(|v| v.turn(id, turn))
    }
    fn leave(&mut self, gone: &[usize]) -> Option<Update> {
        self.action(|v| v.leave(gone))
    }
    fn shortcut(&mut self, mods: KeyModifiers, key: &str) -> Option<Update> {
        self.action(|v| v.shortcut(mods, key))
    }
    fn shortcut_key_up(&mut self, key: &str) {
        self.read(|v| v.shortcut_key_up(key));
    }
    fn clear_shortcut_held(&mut self) {
        self.read(View::clear_shortcut_held);
    }
    fn memory_pressure(&mut self, level: MemoryPressure) -> Option<Update> {
        self.action(|v| v.memory_pressure(level))
    }
    fn notification_click(&mut self, id: &str) -> Option<Update> {
        self.action(|v| v.notification_click(id))
    }
    fn accepts_deep_links(&self) -> bool {
        self.program.state().view.accepts_deep_links()
    }
    fn deep_link(&mut self, url: &str) -> Option<Update> {
        self.action(|v| v.deep_link(url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::bridge::HostValue;

    #[derive(Default)]
    struct Model {
        overflow: Option<Range<u32>>,
        key: usize,
        path: Vec<Target>,
        replies: Vec<(usize, usize, Vec<Target>)>,
    }

    impl View for Model {
        fn take_init_overflow(&mut self) -> Option<Range<u32>> {
            self.overflow.take()
        }
        fn draw(&self, _: &mut Column<'_>) {}
        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<Range<u32>> {
            None
        }
        fn focus_path(&mut self, path: &mut dyn Iterator<Item = Target>) -> bool {
            let next: Vec<_> = path.collect();
            let changed = self.path != next;
            self.path = next;
            changed
        }
        fn native_result(&mut self, action: usize, _: HostValue) -> Option<Update> {
            self.replies
                .push((self.key, action, std::mem::take(&mut self.path)));
            None
        }
    }

    impl WindowModel for Model {
        fn roots(&self, _: impl FnMut(usize, SurfaceSpec)) {}
        fn select(&mut self, key: usize) {
            self.key = key;
        }
    }

    #[test]
    fn mount_overflow_is_consumed_once_across_windows() {
        let program = SharedProgram::new(Model {
            overflow: Some(7..12),
            ..Model::default()
        });
        assert_eq!(program.mount(&1).take_init_overflow(), Some(7..12));
        assert_eq!(program.mount(&2).take_init_overflow(), None);
    }

    #[test]
    fn replies_see_their_own_window_and_focus_path() {
        let program = SharedProgram::new(Model::default());
        let mut left = program.mount(&1);
        let mut right = program.mount(&2);
        let a = [Target::Action(10), Target::Control(0)];
        let b = [Target::Action(20), Target::Control(0)];
        assert!(left.focus_path(&mut a.into_iter()));
        assert!(right.focus_path(&mut b.into_iter()));
        assert!(!left.focus_path(&mut a.into_iter()));
        right.native_result(42, HostValue::Unit);
        left.native_result(43, HostValue::Unit);
        assert_eq!(
            program.state().view.replies,
            [(2, 42, b.to_vec()), (1, 43, a.to_vec())]
        );
    }
}
