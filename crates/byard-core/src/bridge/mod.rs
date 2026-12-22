//! The controller boundary (RFC-0028): the `Send`-only wire type, the
//! object-safe [`Controller`] trait, and the [`ControllerRegistry`], all in
//! `byard-core` so the trait that both the app crate and the interpreter speak
//! drags **no** `byard-compiler` dependency into core. Nothing here
//! knows about `Signal`/`Value`/views; the `Value ⇄ HostValue` conversions live
//! one layer up in `byard-compiler`, which depends on core, never the reverse.
//!
//! Everything that crosses the logic ↔ Tokio-pool boundary is `Send` data
//! (signals stay on the logic thread): [`HostValue`] is `Send + 'static` and
//! holds no `Signal`, `Fn`, or view handle (statically asserted below).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

mod arguments;
mod caught;
pub mod contract;
pub mod inspect;
mod order;
#[cfg(feature = "process-controllers")]
pub mod process;
mod stream;
mod strict;
pub use strict::{Cross, Message};
mod values;

pub use arguments::{Arguments, HostValueError, failure, reply};
use contract::{Descriptor, MethodRef, TypeRef};
pub use inspect::{FieldsWriter, InspectFields, InspectValue, ValueWriter};
pub use stream::{
    BoxStream, Feed, STREAM_QUEUE, Sender, Stream, StreamClosed, StreamEnd, StreamError,
    StreamItem, feed, next_item,
};
#[doc(hidden)]
pub use values::{case_of, not_a_case};

/// A boxed, `Send` future, the return shape of an async controller method
/// after type erasure (RFC-0028 §2).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Shared, immutable bytes: what [`HostValue::Bytes`] carries. Cloning one
/// shares the allocation; `Bytes::from(vec)` takes a `Vec<u8>` over without a
/// copy.
pub use bytes::Bytes;

/// The neutral, `Send`, serialization-free boundary value (RFC-0028 §1). It
/// mirrors the data subset of the interpreter's `Value` (and RFC-0027's
/// `Record`), so a controller's arguments and results drop straight into the
/// reactive tree without copying through serde. `Signal`/`Memo`/`Fn` have **no**
/// `HostValue` form, passing one as a controller argument is a compile error
/// (`NonDataControllerArg`) in `byard-compiler`.
#[derive(Clone, Debug, PartialEq)]
pub enum HostValue {
    /// The unit value.
    Unit,
    /// A boolean.
    Bool(bool),
    /// A 64-bit integer.
    Int(i64),
    /// A 64-bit float.
    Float(f64),
    /// A UTF-8 string.
    Str(String),
    /// An ordered list.
    List(Vec<HostValue>),
    /// A name-keyed, ordered record (RFC-0027 §6 shape).
    Record(Vec<(String, HostValue)>),
    /// Raw bytes: decoded pixels, a file's contents. What a controller hands
    /// a native view that draws an image (RFC-0039). `byld` has no value for
    /// it, so a view written in `byld` reads it as nothing.
    ///
    /// Shared, not owned: cloning it, handing it to a view and writing it to a
    /// layer all share one allocation, so an image crosses from the controller
    /// to the GPU without being copied. `Bytes::from(vec)` takes a `Vec<u8>`
    /// over without copying it either.
    Bytes(Bytes),
}

// The boundary type is `Send + 'static` and owns only plain data.
const _: () = {
    const fn assert_send_static<T: Send + 'static>() {}
    assert_send_static::<HostValue>();
};

impl HostValue {
    /// Reads a record field by name, if this is a [`HostValue::Record`] that has
    /// it. A convenience for controller code assembling replies.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&HostValue> {
        match self {
            HostValue::Record(fields) => fields.iter().find(|(k, _)| k == name).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Converts a [`HostValue`] argument into a controller method's Rust parameter
/// type (RFC-0028 §2). Total but lenient: a mismatched shape yields the type's
/// [`Default`]-ish fallback rather than panicking (arguments are user-derived,
/// and user data never panics). A number past the end of an integer type is what
/// a call is refused for, by [`try_from_host`](Self::try_from_host).
///
/// Implemented for scalars, `String`, `Duration`, `HostValue`
/// itself, `Option<T>`, `Vec<T>`, and the sets and maps of the standard
/// library. A struct with named fields derives it, from a
/// [`HostValue::Record`], and so does an enum: `#[derive(FromHostValue)]`,
/// re-exported by the `byard` crate. Anything else implements it by hand.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be read from a controller argument",
    label = "this type does not implement `FromHostValue`",
    note = "a struct with named fields, or an enum, can derive it: `#[derive(byard::FromHostValue)]`",
    note = "or take a `HostValue` and read it with `HostValue::field`"
)]
pub trait FromHostValue: Sized {
    /// What this type is to a view, for the controller's [`Descriptor`]. A derive says it; a
    /// conversion written by hand that does not is described as `Any`, which every value is.
    const HOST_TYPE: TypeRef = TypeRef::Any;

    /// Builds `Self` from a boundary value, whatever it is. A number past the
    /// end of an integer type is the nearest number the type has.
    fn from_host(value: HostValue) -> Self;

    /// Builds `Self` from a boundary value, or says why it cannot be one. A
    /// call whose argument is refused is answered with that error, and its
    /// method does not run.
    ///
    /// The default takes everything [`from_host`](Self::from_host) does. A type
    /// that has a range, or that holds others, says more.
    ///
    /// # Errors
    ///
    /// Why the value is not one of this type, and where in it.
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        Ok(Self::from_host(value))
    }

    /// What a parameter of this type is when a call leaves it out. `None`, the
    /// default, for a type that has to be given: only an `Option` need not be.
    #[must_use]
    fn left_out() -> Option<Self> {
        None
    }
}

/// Converts a controller method's return/error type into a [`HostValue`] to send
/// back across the boundary (RFC-0028 §2). Implemented for scalars, `String`,
/// `Duration`, `HostValue` itself, `Option<T>`, `Vec<T>`, and the sets and maps
/// of the standard library. A struct with named fields derives it, into a
/// [`HostValue::Record`], and so does an enum: `#[derive(IntoHostValue)]`,
/// re-exported by the `byard` crate. Anything else implements it by hand.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be sent back from a controller method",
    label = "this type does not implement `IntoHostValue`",
    note = "a struct with named fields, or an enum, can derive it: `#[derive(byard::IntoHostValue)]`",
    note = "or build a `HostValue::Record` by hand"
)]
pub trait IntoHostValue {
    /// What this type is to a view, as
    /// [`FromHostValue::HOST_TYPE`] says it for a parameter.
    const HOST_TYPE: TypeRef = TypeRef::Any;

    /// Consumes `self` into a boundary value, whatever it is. A number past the
    /// end of what crosses is the nearest number that does.
    fn into_host(self) -> HostValue;

    /// Consumes `self` into a boundary value, or says why it has none. A call
    /// whose answer is refused is answered with that error.
    ///
    /// The default sends everything [`into_host`](Self::into_host) does. A type
    /// with values that do not cross, as a `u64` past the largest `Int`, or
    /// that holds others, says more.
    ///
    /// # Errors
    ///
    /// Why the value does not cross, and where in it.
    fn try_into_host(self) -> Result<HostValue, HostValueError>
    where
        Self: Sized,
    {
        Ok(self.into_host())
    }
}

impl FromHostValue for HostValue {
    fn from_host(value: HostValue) -> Self {
        value
    }
}
impl IntoHostValue for HostValue {
    fn into_host(self) -> HostValue {
        self
    }
}

impl FromHostValue for () {
    const HOST_TYPE: TypeRef = TypeRef::Nothing;
    fn from_host(_: HostValue) -> Self {}
}
impl IntoHostValue for () {
    const HOST_TYPE: TypeRef = TypeRef::Nothing;
    fn into_host(self) -> HostValue {
        HostValue::Unit
    }
}

impl FromHostValue for bool {
    const HOST_TYPE: TypeRef = TypeRef::Bool;
    fn from_host(value: HostValue) -> Self {
        matches!(value, HostValue::Bool(true))
    }
}
impl IntoHostValue for bool {
    const HOST_TYPE: TypeRef = TypeRef::Bool;
    fn into_host(self) -> HostValue {
        HostValue::Bool(self)
    }
}

impl FromHostValue for String {
    const HOST_TYPE: TypeRef = TypeRef::Str;
    fn from_host(value: HostValue) -> Self {
        match value {
            HostValue::Str(s) => s,
            // Nothing is the empty string, as it is the zero of a number: an
            // argument left out, or a record field that is missing, is not the
            // text "Unit". A list, record or bytes has no text form either.
            // A scalar is written as `{x}` would write it, never in its debug
            // form (`Bool(false)`).
            HostValue::Unit | HostValue::List(_) | HostValue::Record(_) | HostValue::Bytes(_) => {
                String::new()
            }
            HostValue::Bool(b) => b.to_string(),
            HostValue::Int(n) => n.to_string(),
            HostValue::Float(f) => f.to_string(),
        }
    }
}
impl IntoHostValue for String {
    const HOST_TYPE: TypeRef = TypeRef::Str;
    fn into_host(self) -> HostValue {
        HostValue::Str(self)
    }
}
impl IntoHostValue for &str {
    const HOST_TYPE: TypeRef = TypeRef::Str;
    fn into_host(self) -> HostValue {
        HostValue::Str(self.to_string())
    }
}

impl IntoHostValue for f64 {
    const HOST_TYPE: TypeRef = TypeRef::Float;
    fn into_host(self) -> HostValue {
        HostValue::Float(self)
    }
}
impl FromHostValue for f64 {
    const HOST_TYPE: TypeRef = TypeRef::Float;
    #[allow(clippy::cast_precision_loss)]
    fn from_host(value: HostValue) -> Self {
        match value {
            HostValue::Float(f) => f,
            HostValue::Int(n) => n as f64,
            _ => 0.0,
        }
    }
}

/// `f32` crosses as the single float `HostValue` carries.
///
/// The boundary is `f64` because the language's numbers are, and a widget's
/// geometry is `f32` because the GPU's is. Narrowing here, once, is what keeps
/// every native view from writing the same cast (RFC-0039).
impl FromHostValue for f32 {
    const HOST_TYPE: TypeRef = TypeRef::Float32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn from_host(value: HostValue) -> Self {
        match value {
            HostValue::Float(f) => f as Self,
            HostValue::Int(n) => n as Self,
            _ => 0.0,
        }
    }
}
impl IntoHostValue for f32 {
    const HOST_TYPE: TypeRef = TypeRef::Float;
    fn into_host(self) -> HostValue {
        HostValue::Float(f64::from(self))
    }
}

/// A pair of numbers, which is how a `byld` tuple crosses (RFC-0028 §1 maps a
/// tuple to a positional list) and what a widget calls a point.
impl FromHostValue for (f32, f32) {
    fn from_host(value: HostValue) -> Self {
        match value {
            HostValue::List(xs) if xs.len() == 2 => {
                (f32::from_host(xs[0].clone()), f32::from_host(xs[1].clone()))
            }
            _ => (0.0, 0.0),
        }
    }
}
impl IntoHostValue for (f32, f32) {
    fn into_host(self) -> HostValue {
        HostValue::List(vec![self.0.into_host(), self.1.into_host()])
    }
}

/// Generates `FromHostValue`/`IntoHostValue` for every signed/unsigned integer
/// type, going through `i64` (the single integer `HostValue` variant).
macro_rules! int_host_value {
    ($($t:ident),*) => {$(
        impl FromHostValue for $t {
            const HOST_TYPE: TypeRef = TypeRef::Int {
                min: $t::MIN as i64,
                max: $t::MAX as i64,
            };
            fn from_host(value: HostValue) -> Self {
                match value {
                    HostValue::Int(n) => {
                        $t::try_from(n).unwrap_or(if n < 0 { $t::MIN } else { $t::MAX })
                    }
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a float past the end of the type becomes that end"
                    )]
                    HostValue::Float(f) => f as $t,
                    _ => 0,
                }
            }
            fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
                let (min, max) = (i64::from($t::MIN), i64::from($t::MAX));
                arguments::integer_fits(&value, stringify!($t), min, max)?;
                Ok(Self::from_host(value))
            }
        }
        impl IntoHostValue for $t {
            const HOST_TYPE: TypeRef = <Self as FromHostValue>::HOST_TYPE;
            fn into_host(self) -> HostValue {
                HostValue::Int(i64::from(self))
            }
        }
    )*};
}
int_host_value!(i8, i16, i32, u8, u16, u32);

impl FromHostValue for i64 {
    const HOST_TYPE: TypeRef = TypeRef::Int {
        min: i64::MIN,
        max: i64::MAX,
    };
    fn from_host(value: HostValue) -> Self {
        match value {
            HostValue::Int(n) => n,
            #[allow(clippy::cast_possible_truncation)]
            HostValue::Float(f) => f as i64,
            _ => 0,
        }
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        arguments::integer_fits(&value, "i64", i64::MIN, i64::MAX)?;
        Ok(Self::from_host(value))
    }
}
impl IntoHostValue for i64 {
    const HOST_TYPE: TypeRef = TypeRef::Int {
        min: i64::MIN,
        max: i64::MAX,
    };
    fn into_host(self) -> HostValue {
        HostValue::Int(self)
    }
}

/// Nothing is `None`, and anything else is `Some`: how a record field that may
/// be left out crosses.
impl<T: FromHostValue> FromHostValue for Option<T> {
    const HOST_TYPE: TypeRef = TypeRef::optional(&T::HOST_TYPE);
    fn from_host(value: HostValue) -> Self {
        match value {
            HostValue::Unit => None,
            other => Some(T::from_host(other)),
        }
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        match value {
            HostValue::Unit => Ok(None),
            other => T::try_from_host(other).map(Some),
        }
    }
    fn left_out() -> Option<Self> {
        Some(None)
    }
}
impl<T: IntoHostValue> IntoHostValue for Option<T> {
    const HOST_TYPE: TypeRef = TypeRef::optional(&T::HOST_TYPE);
    fn into_host(self) -> HostValue {
        self.map_or(HostValue::Unit, IntoHostValue::into_host)
    }
    fn try_into_host(self) -> Result<HostValue, HostValueError> {
        self.map_or(Ok(HostValue::Unit), IntoHostValue::try_into_host)
    }
}

impl<T: FromHostValue> FromHostValue for Vec<T> {
    const HOST_TYPE: TypeRef = TypeRef::List(&T::HOST_TYPE);
    fn from_host(value: HostValue) -> Self {
        match value {
            HostValue::List(xs) => xs.into_iter().map(T::from_host).collect(),
            _ => Vec::new(),
        }
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        let HostValue::List(xs) = value else {
            return Ok(Self::from_host(value));
        };
        xs.into_iter()
            .enumerate()
            .map(|(i, x)| T::try_from_host(x).map_err(|e| e.in_item(i)))
            .collect()
    }
}
impl<T: IntoHostValue> IntoHostValue for Vec<T> {
    const HOST_TYPE: TypeRef = TypeRef::List(&T::HOST_TYPE);
    fn into_host(self) -> HostValue {
        HostValue::List(self.into_iter().map(IntoHostValue::into_host).collect())
    }
    fn try_into_host(self) -> Result<HostValue, HostValueError> {
        values::try_list(self.into_iter())
    }
}

/// What [`Controller::dispatch_call`] and [`Controller::dispatch_stream`] need
/// from the [`Dispatcher`] when a controller handles dispatch itself.
pub struct DispatchContext<'a> {
    /// The relay's Tokio runtime handle.
    pub handle: &'a tokio::runtime::Handle,
    /// The sender for delivering replies back to the logic thread.
    pub tx: &'a crate::relay::IoSender,
    /// The continuation id assigned to this call or stream.
    pub continuation_id: u64,
    /// Whether the dispatcher is recording call timings as [`TimedReply`].
    pub timed: bool,
}

/// A Rust struct exposed to `byld` as an ambient, async-dispatchable service
/// (RFC-0028 §2). `#[byard_controller]` generates the implementation; apps may
/// also implement it by hand. Object-safe so the registry can hold
/// `Arc<dyn Controller>`.
pub trait Controller: Send + Sync {
    /// The stable type name used as the `inject` key, the struct's ident.
    fn type_name(&self) -> &'static str;

    /// The controller's `inject` name. Defaults to [`type_name`](Self::type_name);
    /// a controller whose name is only known at runtime (such as a process
    /// controller) overrides this.
    fn name(&self) -> &str {
        self.type_name()
    }

    /// Whether `method` produces a stream. Defaults to checking
    /// [`stream_methods`](Self::stream_methods).
    fn is_stream_method(&self, method: &str) -> bool {
        self.stream_methods().contains(&method)
    }

    /// Whether `method` is a stream whose items coalesce to the newest value
    /// per tick. Defaults to checking [`latest_methods`](Self::latest_methods).
    fn is_latest_method(&self, method: &str) -> bool {
        self.latest_methods().contains(&method)
    }

    /// Called when the [`Dispatcher`] is created so a controller that manages
    /// background tasks (such as a process controller) can attach to the pool
    /// and reply sender.
    fn attach(&self, _handle: &tokio::runtime::Handle, _tx: &crate::relay::IoSender) {}

    /// Intercepts a one-shot call before the in-process `invoke` path.
    /// Returning `Some(handle)` means this controller handled dispatch itself.
    fn dispatch_call(
        &self,
        _ctx: DispatchContext<'_>,
        _method: &str,
        _args: &mut Vec<HostValue>,
    ) -> Option<CallHandle> {
        None
    }

    /// Intercepts a stream call before the in-process `invoke_stream` path.
    /// Returning `Some(handle)` means this controller handled dispatch itself.
    fn dispatch_stream(
        &self,
        _ctx: DispatchContext<'_>,
        _method: &str,
        _args: &mut Vec<HostValue>,
    ) -> Option<CallHandle> {
        None
    }

    /// What this controller offers, when `#[byard_controller]` wrote it
    /// (RFC-0080 §2). `None`, the default, for one written by hand, which no
    /// file describes and nothing compares.
    fn descriptor(&self) -> Option<&'static Descriptor> {
        None
    }

    /// Dispatches one async method by name, converting `args` into the method's
    /// Rust parameter types, awaiting it, and mapping `Ok`/`Err` back to
    /// [`HostValue`]. Returns a boxed future; it never blocks the caller (the
    /// blocking/async work runs on the Tokio pool). An unknown method
    /// resolves to an `Err` reply, never a panic.
    ///
    /// The [`Dispatcher`] calls this on the logic thread, in the order the
    /// program made the calls, and only the returned future goes to the pool.
    /// The part before the future is therefore where a controller can note
    /// that order (as [`Store`](crate::cap::Store) does, so the last `set` of
    /// a key is the one on disk), and it must stay cheap: parsing, I/O and
    /// anything else that takes time belongs inside the future.
    fn invoke(
        &self,
        method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>>;

    /// The methods that produce a stream rather than one answer (RFC-0070 §1),
    /// in the byld spelling.
    ///
    /// `#[byard_controller]` fills this in from the methods whose return type
    /// is a `Stream`; the interpreter reads it to tell `each`/`done` from
    /// `ok`/`err` before a call is placed, and `byard check` reads it for the
    /// controllers it knows statically.
    fn stream_methods(&self) -> &'static [&'static str] {
        &[]
    }

    /// The stream methods whose items are coalesced to the newest one per
    /// tick (RFC-0070 §1), marked `#[byard(latest)]`.
    ///
    /// A title, a progress value or a cursor position wants the latest value,
    /// not every one of them: the queue keeps the newest and drops the rest
    /// before an arm runs.
    fn latest_methods(&self) -> &'static [&'static str] {
        &[]
    }

    /// Starts `method` as a stream, converting its items to the boundary type.
    ///
    /// `None` when `method` is not a stream method (or is unknown). The
    /// default is `None`; `#[byard_controller]` implements it for the methods
    /// [`stream_methods`](Self::stream_methods) names. Like
    /// [`invoke`](Self::invoke) it is called on the logic thread, in the order
    /// the program makes its calls, so it makes the stream and leaves the work
    /// to its polls: those run on the pool, and the stream is dropped
    /// (cancelled) when its subscription ends.
    fn invoke_stream(&self, method: &str, args: Vec<HostValue>) -> Option<BoxStream> {
        let _ = (method, args);
        None
    }

    /// Whether a call of `method` still running when its scope unmounts must
    /// run to its end (RFC-0070 §2). By default it is cancelled with the
    /// scope; answer `true` for a write that must not be cut short, marked
    /// `#[byard(complete)]`. Those futures run one at a time in placement
    /// order across all such methods of this controller. A stream always
    /// stops with its scope.
    fn completes_on_unmount(&self, _method: &str) -> bool {
        false
    }

    /// Whether a call of `method` still running as the app quits may be cut
    /// off. By default it may not: the app waits for it, for a couple of
    /// seconds at most, since the call may be saving something. Answer `true`
    /// for one that only reads, marked `#[byard(read)]`.
    fn abandoned_on_exit(&self, _method: &str) -> bool {
        false
    }

    /// Maximum running time, starting when the method gets its turn.
    fn deadline(&self, _method: &str) -> Option<std::time::Duration> {
        None
    }

    /// Writes the controller's fields for an inspect tool (RFC-0077 Q4). By
    /// default it writes none; `#[byard_controller]` overrides it, with
    /// `byard`'s `inspect` feature, for a controller whose struct is marked
    /// too. Called on the logic thread while a tool watches a view that
    /// injects the controller, so it must not block: [`InspectValue`] reads a
    /// lock with `try_lock`.
    fn inspect_fields(&self, out: &mut FieldsWriter) {
        let _ = out;
    }
}

/// A `Copy` index into the [`ControllerRegistry`]. Read only on the logic thread
/// (it only *schedules* work onto the pool, never dereferences a controller off
/// that thread), so it stays arena-friendly and cheap to store in a
/// `Value`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ControllerId(pub u32);

/// The engine-owned set of registered controllers (RFC-0028 §3), keyed by
/// `name()`. Held by the app/engine and reachable from the logic thread;
/// `App::provide(c)` inserts `c.name() → Arc::new(c)`.
#[derive(Default, Clone)]
pub struct ControllerRegistry {
    /// Insertion order preserved so [`ControllerId`] indices are stable.
    controllers: Vec<Arc<dyn Controller>>,
}

impl ControllerRegistry {
    /// A new, empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `controller`, returning its stable [`ControllerId`]. Re-inserting
    /// a controller with the same `name()` replaces the earlier one but
    /// keeps its id (last provider wins, arena-stable).
    pub fn insert(&mut self, controller: Arc<dyn Controller>) -> ControllerId {
        if let Some(idx) = self
            .controllers
            .iter()
            .position(|c| c.name() == controller.name())
        {
            self.controllers[idx] = controller;
            return ControllerId(u32::try_from(idx).unwrap_or(u32::MAX));
        }
        let idx = u32::try_from(self.controllers.len()).unwrap_or(u32::MAX);
        self.controllers.push(controller);
        ControllerId(idx)
    }

    /// The [`ControllerId`] registered under `name`, if any.
    #[must_use]
    pub fn id_of(&self, name: &str) -> Option<ControllerId> {
        self.controllers
            .iter()
            .position(|c| c.name() == name)
            .map(|idx| ControllerId(u32::try_from(idx).unwrap_or(u32::MAX)))
    }

    /// Whether a controller named `name` is registered.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.controllers.iter().any(|c| c.name() == name)
    }

    /// The controller handle at `id`, if the id is in range.
    #[must_use]
    pub fn get(&self, id: ControllerId) -> Option<Arc<dyn Controller>> {
        self.controllers.get(id.0 as usize).cloned()
    }

    /// The registered controller names, in insertion order.
    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.controllers.iter().map(|c| c.name())
    }

    /// How many controllers are registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.controllers.len()
    }

    /// Whether the registry is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.controllers.is_empty()
    }
}

/// A completed controller call delivered back to the logic thread (RFC-0028 §5).
/// Sent over the relay's `io_result` channel as a `Box<dyn Any + Send>` and
/// downcast by `Interpreter::apply_io_results`, which runs the matching `ok`/`err`
/// arm keyed by `continuation_id` (a one-shot continuation).
pub struct ControllerReply {
    /// The continuation this reply resumes; a reply whose id was dropped (its
    /// view unmounted) is discarded, never applied.
    pub continuation_id: u64,
    /// The success (`Ok`) or error (`Err`) payload, as `Send` data.
    pub result: Result<HostValue, HostValue>,
}

/// When the pool started and finished running a call, in nanoseconds on the
/// engine's telemetry clock ([`crate::telemetry::now_ns`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolTimes {
    /// When the pool first polled the call's future.
    pub started_ns: u64,
    /// When the future answered.
    pub finished_ns: u64,
}

/// A [`ControllerReply`] with the pool's times, sent in its place while the
/// dispatcher times its calls ([`Dispatcher::time_calls`]), for an inspect
/// tool's call log (RFC-0077 §5).
pub struct TimedReply {
    /// The reply.
    pub reply: ControllerReply,
    /// When the pool ran the call.
    pub pool: PoolTimes,
}

/// An armed timer, cancelled when this handle is dropped (RFC-0029 §5).
///
/// Cancellation on drop rather than an explicit `stop()` because the failure
/// mode of the explicit form is a timer that keeps firing into a view that no
/// longer exists, and that failure is invisible until something writes a `var`
/// nobody is watching. Tying it to ownership makes "the scope went away" and
/// "the timer stopped" the same event.
#[cfg(feature = "runtime-io")]
pub struct TimerHandle {
    abort: tokio::task::AbortHandle,
}

#[cfg(feature = "runtime-io")]
impl Drop for TimerHandle {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// Type-erased cancellation hook so `CallHandle::drop` does not statically
/// reference `bridge::process` in apps that never construct a process controller.
pub(crate) trait CancelHandle: Send {
    fn disarm(&mut self);
}

/// How dropping a [`CallHandle`] cancels the underlying work.
enum CallCancel {
    Abort(tokio::task::AbortHandle),
    #[cfg_attr(
        not(feature = "process-controllers"),
        allow(dead_code, reason = "constructed only by optional controller backends")
    )]
    Custom(Box<dyn CancelHandle>),
}

/// A controller call or stream running on the pool, cancelled when this
/// handle is dropped (RFC-0070 §2).
///
/// The same ownership rule as [`TimerHandle`]: the continuation that started
/// the work holds the handle, so a scope that unmounts (and drops its
/// continuations) aborts the task, dropping the future at its next await
/// point. A call marked `#[byard(complete)]` gets a detached handle, which
/// cancels nothing.
pub struct CallHandle {
    cancel: Option<CallCancel>,
}

impl CallHandle {
    /// A handle that aborts `task` when dropped.
    fn aborting(task: tokio::task::AbortHandle) -> Self {
        Self {
            cancel: Some(CallCancel::Abort(task)),
        }
    }

    /// A handle backed by a type-erased cancellation hook.
    #[cfg_attr(
        not(feature = "process-controllers"),
        allow(dead_code, reason = "used by optional controller backends")
    )]
    pub(crate) fn custom(handle: Box<dyn CancelHandle>) -> Self {
        Self {
            cancel: Some(CallCancel::Custom(handle)),
        }
    }

    /// A handle that cancels nothing: the call runs to its end.
    fn detached() -> Self {
        Self { cancel: None }
    }

    /// Stops cancelling on drop. For a call nothing tracks (fire-and-forget),
    /// which must still run.
    pub fn detach(mut self) {
        if let Some(cancel) = self.cancel.take() {
            match cancel {
                CallCancel::Abort(_) => {}
                CallCancel::Custom(mut handle) => handle.disarm(),
            }
        }
    }
}

impl Drop for CallHandle {
    fn drop(&mut self) {
        if let Some(CallCancel::Abort(abort)) = &self.cancel {
            abort.abort();
        }
        // `CallCancel::Custom(handle)` runs its own `Drop` unless disarmed.
    }
}

/// A timer effect firing (RFC-0029 §5): a zero-argument reply delivered through
/// the same logic-thread apply path as a [`ControllerReply`], running the
/// timer's action.
pub struct TimerTick {
    /// The timer's continuation (its bound action).
    pub continuation_id: u64,
}

/// The interpreter's whole view of the async world (RFC-0028 §5 step 2).
///
/// The logic thread needs three things to place a call: the registry to look
/// the controller up in, a runtime handle to spawn on, and the sender the
/// reply comes back through. Bundling them here rather than handing the
/// interpreter a `tokio::runtime::Handle` directly is what keeps
/// `byard-compiler` free of any async dependency: it holds one `Dispatcher`,
/// calls [`spawn_call`](Dispatcher::spawn_call), and never names a future, a
/// runtime or a channel.
///
/// Cheap to clone (a few handles) and `Send`, so it can be moved into the
/// logic-thread factory closure alongside the compiled views.
#[derive(Clone)]
pub struct Dispatcher {
    registry: ControllerRegistry,
    handle: tokio::runtime::Handle,
    tx: crate::relay::IoSender,
    /// Whether calls are sent back as a [`TimedReply`], while an inspect tool
    /// logs them.
    timed: bool,
    /// The calls placed so far on each controller, by its id, in the order they
    /// start in: a slow method holds up its own controller and no other. Shared
    /// by clones.
    orders: Arc<[order::StartOrder]>,
}

impl Dispatcher {
    /// Bundles a registry, a runtime handle and a reply sender.
    #[must_use]
    pub fn new(
        registry: ControllerRegistry,
        handle: tokio::runtime::Handle,
        tx: crate::relay::IoSender,
    ) -> Self {
        for controller in &registry.controllers {
            controller.attach(&handle, &tx);
        }
        let orders = registry
            .controllers
            .iter()
            .map(|_| order::StartOrder::default())
            .collect();
        Self {
            registry,
            handle,
            tx,
            timed: false,
            orders,
        }
    }

    /// The next place among the calls of the controller at `id`, which the
    /// registry has.
    fn place(&self, id: ControllerId) -> order::Place {
        self.orders[id.0 as usize].place()
    }

    /// Times each call on the pool from now on, and sends it back as a
    /// [`TimedReply`] (`on`), or stops (RFC-0077 §5). Off, a call is placed
    /// exactly as it would be without inspection: the choice is one branch
    /// when the call is placed.
    pub const fn time_calls(&mut self, on: bool) {
        self.timed = on;
    }

    /// The registered controllers, so the interpreter can seed one ambient
    /// handle per controller at mount and resolve `inject T as x`.
    #[must_use]
    pub fn registry(&self) -> &ControllerRegistry {
        &self.registry
    }

    /// The shared [`WakeHub`](crate::relay::WakeHub) for the relay this
    /// dispatcher talks to.
    #[must_use]
    pub fn wake_hub(&self) -> &Arc<crate::relay::WakeHub> {
        self.tx.wake_hub()
    }

    /// Arms a timer that delivers a [`TimerTick`] for `continuation_id`
    /// (RFC-0029 §5), repeating every `dur_ms` when `every`, or once after it.
    ///
    /// Returns the handle whose drop **cancels** the timer. That is the whole
    /// leak story (a scope's effects die with the scope): the effect that armed
    /// the timer owns the handle, and an effect that unmounts drops its state,
    /// so there is no separate "stop" path to forget to call and no way for a
    /// task to outlive the scope that started it.
    ///
    /// A `0 ms` interval is refused rather than armed: a zero-period
    /// `tokio::time::interval` fires as fast as the pool can send, which is a
    /// livelock dressed as a timer.
    #[cfg(feature = "runtime-io")]
    #[must_use]
    pub fn spawn_timer(
        &self,
        every: bool,
        dur_ms: u64,
        continuation_id: u64,
    ) -> Option<TimerHandle> {
        if dur_ms == 0 {
            return None;
        }
        let period = std::time::Duration::from_millis(dur_ms);
        let tx = self.tx.clone();
        let task = self.handle.spawn(async move {
            if every {
                let mut ticks = tokio::time::interval(period);
                // A stalled runtime must not produce a burst. Tokio's default
                // is `Burst`, which delivers every tick the stall swallowed as
                // fast as it can once things recover: a laptop closed for an
                // hour with `every 5min` running would wake to twelve
                // back-to-back refreshes, which for a polling timer means
                // twelve back-to-back requests. `Skip` resumes at the steady
                // cadence, which is what "every five minutes" means.
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                // The first tick of a Tokio interval completes immediately;
                // `every 5min` means "in five minutes", not "now and then every
                // five minutes", so the immediate one is consumed here.
                ticks.tick().await;
                loop {
                    ticks.tick().await;
                    if tx.send(Box::new(TimerTick { continuation_id })).is_err() {
                        // The logic thread is gone (shutdown): stop rather than
                        // spin sending into a closed channel.
                        break;
                    }
                }
            } else {
                tokio::time::sleep(period).await;
                let _ = tx.send(Box::new(TimerTick { continuation_id }));
            }
        });
        Some(TimerHandle {
            abort: task.abort_handle(),
        })
    }

    /// Schedules `method` on the controller at `id` and arranges for its
    /// result to arrive on the logic thread as a [`ControllerReply`] tagged
    /// with `continuation_id` (RFC-0028 §5 steps 2–3).
    ///
    /// Calls of one controller start in the order they are made: what a method
    /// does before its first `.await` is done before the next call's method
    /// begins, and from there on they overlap. A method that keeps its thread
    /// for long lets the next one begin all the same. Calls of two controllers
    /// do not wait for each other. A `complete` call waits for the previous
    /// `complete` call to finish before joining this start order.
    ///
    /// Returns the handle whose drop **cancels** the call (RFC-0070 §2),
    /// unless the controller marked the method `complete`. The caller keeps it
    /// with the continuation; a fire-and-forget call detaches it instead.
    ///
    /// Returns immediately: nothing here awaits, and the controller's own work
    /// runs entirely on the pool. An unregistered `id` yields an
    /// **error reply** rather than silence, so the call site's `err` arm runs
    /// and the developer sees the mismatch instead of a call that vanished. So
    /// does a method that panics, with the `kind` `panicked` and what it said.
    #[must_use]
    pub fn spawn_call(
        &self,
        id: ControllerId,
        method: &str,
        args: Vec<HostValue>,
        continuation_id: u64,
    ) -> CallHandle {
        self.run_call(id, method.into(), args, continuation_id, None)
    }

    /// Place a call whose arguments were converted by [`Message::argument`].
    /// A refusal takes the same route back as an asynchronous answer.
    #[must_use]
    pub fn spawn_view(
        &self,
        id: ControllerId,
        method: String,
        args: Vec<HostValue>,
        continuation_id: u64,
        stream: bool,
        checked: Result<Option<&'static MethodRef>, HostValue>,
    ) -> CallHandle {
        let contract = match checked {
            Ok(contract) => contract,
            Err(error) => return self.reject(continuation_id, stream, error),
        };
        if let Some(m) = contract
            && let Some(missing) = m
                .params
                .iter()
                .skip(args.len())
                .find(|p| !matches!(p.ty, TypeRef::Optional(_)))
        {
            return self.reject(
                continuation_id,
                stream,
                arguments::refused("bad_argument", "missing argument", missing.name),
            );
        }
        if stream {
            self.run_stream(id, method, args, continuation_id, contract)
        } else {
            self.run_call(id, method, args, continuation_id, contract)
        }
    }

    fn reject(&self, continuation_id: u64, stream: bool, error: HostValue) -> CallHandle {
        if stream {
            let _ = self.tx.send(Box::new(StreamError {
                continuation_id,
                error,
            }));
        } else {
            let _ = self.tx.send(Box::new(ControllerReply {
                continuation_id,
                result: Err(error),
            }));
        }
        CallHandle::detached()
    }

    fn run_call(
        &self,
        id: ControllerId,
        method: String,
        mut args: Vec<HostValue>,
        continuation_id: u64,
        contract: Option<&'static MethodRef>,
    ) -> CallHandle {
        let Some(controller) = self.registry.get(id) else {
            // Delivered through the same channel as a real reply so the
            // failure is observed at the same place, and in the same tick
            // order, as a successful one.
            let _ = self.tx.send(Box::new(ControllerReply {
                continuation_id,
                result: Err(HostValue::Record(vec![
                    ("kind".into(), HostValue::Str("unregistered".into())),
                    (
                        "message".into(),
                        HostValue::Str(format!(
                            "no controller is registered for this handle (method `{method}`)"
                        )),
                    ),
                ])),
            }));
            return CallHandle::detached();
        };
        let ctx = DispatchContext {
            handle: &self.handle,
            tx: &self.tx,
            continuation_id,
            timed: self.timed,
        };
        if let Some(handle) = controller.dispatch_call(ctx, &method, &mut args) {
            return handle;
        }
        let complete = controller.completes_on_unmount(&method);
        let deadline = controller.deadline(&method);
        let running = match self.orders[id.0 as usize].reserve(contract.is_some()) {
            Ok(guard) => guard,
            Err(error) => return self.reject(continuation_id, false, error),
        };
        let tx = self.tx.clone();
        // Counted here, not in the task: a task the pool has not started yet
        // is asked for all the same.
        let held = (complete || !controller.abandoned_on_exit(&method)).then(|| tx.hold_exit());
        let quit = held.is_none().then(|| tx.on_exit());
        // Called here, on the logic thread, and not inside the task: tasks
        // start in whatever order the pool picks them up, so two calls made one
        // after the other could reach the controller the other way round. The
        // body of a macro-made method is in the future, so that is polled in
        // the same order.
        let call = caught::caught(&method, || controller.invoke(&method, args));
        let timed = self.timed;
        let run = move |place: order::Place| async move {
            // Timed from its turn, not from when it was placed: what it waited
            // for is the call before it.
            let clock = || timed.then(crate::telemetry::now_ns);
            let (started_ns, result) = match call {
                Ok(call) => {
                    let starting = place.turn().await;
                    let started_ns = clock();
                    let work = starting.begin(caught::answer(&method, call));
                    let mut work = std::pin::pin!(work);
                    let answer = match deadline {
                        None => work.await,
                        Some(limit) => {
                            let end = tokio::time::Instant::now() + limit;
                            match tokio::time::timeout_at(end, work.as_mut()).await {
                                Ok(answer) if tokio::time::Instant::now() < end => answer,
                                late => {
                                    let _ = tx.send(Box::new(ControllerReply {
                                        continuation_id,
                                        result: Err(crate::cap::error(
                                            "timed_out",
                                            "controller deadline passed",
                                        )),
                                    }));
                                    // Keep the write's place until it finishes. A blocking
                                    // poll may already have finished past the deadline.
                                    if complete && late.is_err() {
                                        let _ = work.await;
                                    }
                                    return;
                                }
                            }
                        }
                    };
                    (started_ns, answer)
                }
                Err(panicked) => (clock(), Err(panicked)),
            };
            let finished_ns = clock();
            let result = strict::answer(contract, result);
            drop(running);
            drop(held);
            let reply = ControllerReply {
                continuation_id,
                result,
            };
            // The relay may already be gone on shutdown; a dropped send is
            // correct then, there is no logic thread left to apply it.
            let _ = match started_ns.zip(finished_ns) {
                Some((started_ns, finished_ns)) => tx.send(Box::new(TimedReply {
                    reply,
                    pool: PoolTimes {
                        started_ns,
                        finished_ns,
                    },
                })),
                None => tx.send(Box::new(reply)),
            };
        };
        if complete {
            self.orders[id.0 as usize].write(&self.handle, run);
            return CallHandle::detached();
        }
        let work = run(self.place(id));
        let task = match quit {
            Some(quit) => self.handle.spawn(order::until_exit(quit, work)),
            None => self.handle.spawn(work),
        };
        CallHandle::aborting(task.abort_handle())
    }

    /// Polls `method` on the controller at `id` as a stream, sending each item
    /// back as a [`StreamItem`] and ending with [`StreamEnd`] or
    /// [`StreamError`] (RFC-0070 §1).
    ///
    /// At most [`STREAM_QUEUE`] items are queued for the logic thread; the
    /// task waits for the logic thread to apply one before polling again, so a
    /// fast producer cannot fill memory. A stream has its place among its
    /// controller's calls, and starts in order with them, as [`spawn_call`] says; its
    /// start is its first poll. A stream that panics ends with a
    /// [`StreamError`] too. Returns the handle whose drop cancels the stream,
    /// dropping the stream itself.
    ///
    /// [`spawn_call`]: Self::spawn_call
    #[must_use]
    pub fn spawn_stream(
        &self,
        id: ControllerId,
        method: String,
        args: Vec<HostValue>,
        continuation_id: u64,
    ) -> CallHandle {
        self.run_stream(id, method, args, continuation_id, None)
    }

    fn run_stream(
        &self,
        id: ControllerId,
        method: String,
        mut args: Vec<HostValue>,
        continuation_id: u64,
        contract: Option<&'static MethodRef>,
    ) -> CallHandle {
        let Some(controller) = self.registry.get(id) else {
            let _ = self.tx.send(Box::new(StreamError {
                continuation_id,
                error: HostValue::Record(vec![
                    ("kind".into(), HostValue::Str("unregistered".into())),
                    (
                        "message".into(),
                        HostValue::Str(format!(
                            "no controller is registered for this handle (method `{method}`)"
                        )),
                    ),
                ]),
            }));
            return CallHandle::detached();
        };
        let ctx = DispatchContext {
            handle: &self.handle,
            tx: &self.tx,
            continuation_id,
            timed: self.timed,
        };
        if let Some(handle) = controller.dispatch_stream(ctx, &method, &mut args) {
            return handle;
        }
        let running = match self.orders[id.0 as usize].reserve(contract.is_some()) {
            Ok(guard) => guard,
            Err(error) => return self.reject(continuation_id, true, error),
        };
        let tx = self.tx.clone();
        // On the logic thread, as a call's `invoke` is and for the same reason.
        // The pool's context is there all the same, for a stream made of a
        // timer or a socket.
        let started = {
            let _pool = self.handle.enter();
            caught::caught(&method, || controller.invoke_stream(&method, args))
        };
        let started = started.and_then(|stream| {
            stream.ok_or_else(|| {
                let message = format!("`{method}` does not produce a stream");
                crate::cap::error("not_a_stream", &message)
            })
        });
        let mut stream = match started {
            Ok(stream) => stream,
            Err(error) => {
                let _ = tx.send(Box::new(StreamError {
                    continuation_id,
                    error,
                }));
                return CallHandle::detached();
            }
        };
        let deadline = controller.deadline(&method);
        let place = self.place(id);
        let task = self.handle.spawn(async move {
            let _running = running;
            let mut starting = Some(place.turn().await);
            let end = deadline.map(|limit| tokio::time::Instant::now() + limit);
            let pump = async {
                let permits = Arc::new(tokio::sync::Semaphore::new(STREAM_QUEUE));
                loop {
                    // One slot before the poll, so that at most STREAM_QUEUE
                    // items are waiting for the logic thread.
                    let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                        break;
                    };
                    let next = caught::next_item(&method, &mut stream);
                    let next = match starting.take() {
                        Some(starting) => {
                            let first = starting.begin(next).await;
                            // The call after this one was woken on this thread, and
                            // runs when it is given back.
                            tokio::task::yield_now().await;
                            first
                        }
                        None => next.await,
                    };
                    if end.is_some_and(|at| tokio::time::Instant::now() >= at) {
                        return false;
                    }
                    match next.map(|result| strict::answer(contract, result)) {
                        Some(Ok(item)) => {
                            let message = StreamItem::with_permit(continuation_id, item, permit);
                            if tx.send(Box::new(message)).is_err() {
                                break;
                            }
                        }
                        Some(Err(error)) => {
                            drop(permit);
                            let _ = tx.send(Box::new(StreamError {
                                continuation_id,
                                error,
                            }));
                            break;
                        }
                        None => {
                            drop(permit);
                            let _ = tx.send(Box::new(StreamEnd { continuation_id }));
                            break;
                        }
                    }
                }
                true
            };
            let finished = match end {
                None => pump.await,
                Some(at) => tokio::time::timeout_at(at, pump).await.unwrap_or(false),
            };
            if !finished {
                let _ = tx.send(Box::new(StreamError {
                    continuation_id,
                    error: crate::cap::error("timed_out", "controller deadline passed"),
                }));
            }
        });
        CallHandle::aborting(task.abort_handle())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers after a while, and notes that it did.
    struct Slow(Arc<std::sync::atomic::AtomicUsize>);

    impl Controller for Slow {
        fn type_name(&self) -> &'static str {
            "Slow"
        }

        fn invoke(
            &self,
            method: &str,
            _args: Vec<HostValue>,
        ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
            let ended = Arc::clone(&self.0);
            let wait = if method == "read" { 60_000 } else { 50 };
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(HostValue::Unit)
            })
        }

        fn deadline(&self, method: &str) -> Option<std::time::Duration> {
            matches!(method, "late" | "save").then_some(std::time::Duration::from_millis(5))
        }

        fn completes_on_unmount(&self, method: &str) -> bool {
            method == "save"
        }

        fn abandoned_on_exit(&self, method: &str) -> bool {
            method == "read"
        }
    }

    #[test]
    fn only_a_complete_call_finishes_after_its_deadline() {
        let ended = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ControllerRegistry::new();
        let slow = registry.insert(Arc::new(Slow(Arc::clone(&ended))));
        let relay = crate::relay::Relay::new().unwrap();
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let _late = dispatcher.spawn_call(slow, "late", Vec::new(), 1);
        let _save = dispatcher.spawn_call(slow, "save", Vec::new(), 2);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut seen = Vec::new();
        while seen.len() < 2 || ended.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert!(std::time::Instant::now() < until);
            if let Some(message) = relay.try_recv_io_result() {
                let reply = message.downcast_ref::<ControllerReply>().unwrap();
                assert_eq!(
                    reply.result.as_ref().unwrap_err().field("kind"),
                    Some(&HostValue::Str("timed_out".into()))
                );
                seen.push(reply.continuation_id);
            }
            std::thread::yield_now();
        }
        seen.sort_unstable();
        assert_eq!(seen, [1, 2]);
        drop(relay);
        assert_eq!(ended.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[cfg(feature = "runtime-io")]
    #[test]
    fn quitting_waits_for_a_write_and_not_for_a_read() {
        let ended = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ControllerRegistry::new();
        let slow = registry.insert(Arc::new(Slow(Arc::clone(&ended))));
        let relay = crate::relay::Relay::new().expect("relay");
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let _read = dispatcher.spawn_call(slow, "read", Vec::new(), 1);
        let _write = dispatcher.spawn_call(slow, "write", Vec::new(), 2);
        let asked = std::time::Instant::now();
        drop(relay);
        assert_eq!(ended.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(asked.elapsed() < std::time::Duration::from_secs(2));
    }

    /// A stream made of a timer, which only the pool can make.
    #[cfg(feature = "runtime-io")]
    struct Ticks(tokio::time::Interval);

    #[cfg(feature = "runtime-io")]
    impl Stream for Ticks {
        type Item = Result<HostValue, HostValue>;

        fn poll_next(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            self.0.poll_tick(cx).map(|_| Some(Ok(HostValue::Unit)))
        }
    }

    #[cfg(feature = "runtime-io")]
    struct Clock;

    #[cfg(feature = "runtime-io")]
    impl Controller for Clock {
        fn type_name(&self) -> &'static str {
            "Clock"
        }

        fn invoke(
            &self,
            _method: &str,
            _args: Vec<HostValue>,
        ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
            Box::pin(async { Ok(HostValue::Unit) })
        }

        fn deadline(&self, method: &str) -> Option<std::time::Duration> {
            (method == "limited").then_some(std::time::Duration::from_millis(20))
        }

        fn invoke_stream(&self, method: &str, _args: Vec<HostValue>) -> Option<BoxStream> {
            if method == "nested" {
                return Some(Box::pin(feed(|tx| async move {
                    for depth in [32, 33, 0] {
                        let value =
                            (0..depth).fold(HostValue::Unit, |v, _| HostValue::List(vec![v]));
                        let _ = tx.send(Ok(value)).await;
                    }
                })));
            }
            let every = std::time::Duration::from_millis(1);
            Some(Box::pin(Ticks(tokio::time::interval(every))))
        }
    }

    #[cfg(feature = "runtime-io")]
    #[test]
    fn a_method_that_has_not_begun_holds_up_its_own_controller_alone() {
        let mut registry = ControllerRegistry::new();
        let ended = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slow = registry.insert(Arc::new(Slow(ended)));
        let clock = registry.insert(Arc::new(Clock));
        let relay = crate::relay::Relay::new().unwrap_or_else(|e| panic!("no relay: {e}"));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let _first = dispatcher.place(slow);
        assert!(!dispatcher.place(slow).is_next());
        assert!(dispatcher.place(clock).is_next());
    }

    #[cfg(feature = "runtime-io")]
    #[test]
    fn a_stream_is_made_where_the_pool_can_be_asked_for_a_timer() {
        let mut registry = ControllerRegistry::new();
        let clock = registry.insert(Arc::new(Clock));
        let relay = crate::relay::Relay::new().unwrap_or_else(|e| panic!("no relay: {e}"));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let _ticks = dispatcher.spawn_stream(clock, "ticks".into(), Vec::new(), 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let first = loop {
            if let Some(result) = relay.try_recv_io_result() {
                break result;
            }
            assert!(std::time::Instant::now() < deadline, "no tick");
            std::thread::yield_now();
        };
        assert!(first.downcast_ref::<StreamItem>().is_some());
    }

    #[cfg(feature = "runtime-io")]
    #[test]
    fn only_a_checked_stream_stops_at_the_first_oversized_item() {
        static NESTED: MethodRef = MethodRef {
            name: "nested",
            doc: "",
            params: &[],
            answer: contract::AnswerRef::Each(TypeRef::Any),
            err: None,
            mode: None,
        };
        let mut registry = ControllerRegistry::new();
        let clock = registry.insert(Arc::new(Clock));
        let relay = crate::relay::Relay::new().unwrap();
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        for method in [Some(&NESTED), None] {
            let _stream =
                dispatcher.spawn_view(clock, "nested".into(), Vec::new(), 1, true, Ok(method));
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut count = 0;
            loop {
                assert!(std::time::Instant::now() < until);
                let Some(message) = relay.try_recv_io_result() else {
                    std::thread::yield_now();
                    continue;
                };
                if message.is::<StreamItem>() {
                    count += 1;
                    continue;
                }
                if method.is_some() {
                    let error = &message.downcast_ref::<StreamError>().unwrap().error;
                    assert_eq!(
                        error.field("kind"),
                        Some(&HostValue::Str("too_large".into()))
                    );
                    assert!(matches!(error.field("message"), Some(HostValue::Str(_))));
                    assert_eq!(count, 1);
                } else {
                    assert!(message.is::<StreamEnd>());
                    assert_eq!(count, 3);
                }
                break;
            }
        }
    }

    #[cfg(feature = "runtime-io")]
    #[test]
    fn a_stream_deadline_covers_all_items() {
        let mut registry = ControllerRegistry::new();
        let clock = registry.insert(Arc::new(Clock));
        let relay = crate::relay::Relay::new().unwrap();
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let _ticks = dispatcher.spawn_stream(clock, "limited".into(), Vec::new(), 1);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < until);
            if let Some(message) = relay.try_recv_io_result()
                && let Some(error) = message.downcast_ref::<StreamError>()
            {
                assert_eq!(
                    error.error.field("kind"),
                    Some(&HostValue::Str("timed_out".into()))
                );
                break;
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn nothing_is_none_and_the_empty_string() {
        assert_eq!(Option::<i64>::from_host(HostValue::Unit), None);
        assert_eq!(Option::<i64>::from_host(HostValue::Int(3)), Some(3));
        assert_eq!(
            Option::<Vec<String>>::from_host(HostValue::List(vec![HostValue::Str("a".into())])),
            Some(vec!["a".to_string()])
        );
        assert_eq!(None::<i64>.into_host(), HostValue::Unit);
        assert_eq!(Some(2_i64).into_host(), HostValue::Int(2));
        // A missing argument or field is not the text "Unit".
        assert_eq!(String::from_host(HostValue::Unit), "");
        assert_eq!(String::from_host(HostValue::Str("x".into())), "x");
    }

    #[test]
    fn host_value_round_trips_every_variant() {
        let values = [
            HostValue::Unit,
            HostValue::Bool(true),
            HostValue::Int(-7),
            HostValue::Float(2.5),
            HostValue::Str("hi".into()),
            HostValue::List(vec![HostValue::Int(1), HostValue::Int(2)]),
            HostValue::Record(vec![
                ("id".into(), HostValue::Int(3)),
                ("done".into(), HostValue::Bool(false)),
            ]),
        ];
        for v in values {
            assert_eq!(v.clone(), v);
        }
    }

    #[test]
    fn record_field_access() {
        let r = HostValue::Record(vec![("tempC".into(), HostValue::Int(21))]);
        assert_eq!(r.field("tempC"), Some(&HostValue::Int(21)));
        assert_eq!(r.field("missing"), None);
    }

    struct Counter;
    impl Controller for Counter {
        fn type_name(&self) -> &'static str {
            "Counter"
        }
        fn invoke(
            &self,
            method: &str,
            args: Vec<HostValue>,
        ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
            let out = match (method, args.first()) {
                ("add", Some(HostValue::Int(n))) => Ok(HostValue::Int(n + 1)),
                _ => Err(HostValue::Str(format!("unknown method {method}"))),
            };
            Box::pin(async move { out })
        }
    }

    #[test]
    fn registry_insert_lookup_and_stable_ids() {
        let mut reg = ControllerRegistry::new();
        let id = reg.insert(Arc::new(Counter));
        assert_eq!(reg.id_of("Counter"), Some(id));
        assert!(reg.contains("Counter"));
        assert!(reg.get(id).is_some());
        assert_eq!(reg.names().collect::<Vec<_>>(), vec!["Counter"]);
        // Re-inserting keeps the id (last provider wins).
        let id2 = reg.insert(Arc::new(Counter));
        assert_eq!(id, id2);
        assert_eq!(reg.len(), 1);
    }

    #[test]
    fn controller_invoke_dispatches_and_errors_on_unknown() {
        let c = Counter;
        let ok = pollster::block_on(c.invoke("add", vec![HostValue::Int(4)]));
        assert_eq!(ok, Ok(HostValue::Int(5)));
        let err = pollster::block_on(c.invoke("nope", vec![]));
        assert!(matches!(err, Err(HostValue::Str(_))));
    }
}
