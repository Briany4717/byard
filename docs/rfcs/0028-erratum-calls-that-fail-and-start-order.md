# Erratum to RFC-0028: the order calls start in, and the calls that fail

- **Status:** Active erratum (amends, does not replace, RFC-0028 and RFC-0070)
- **Author(s):** Briany4717
- **Created:** 2026-12-21
- **Applies to:** RFC-0028 §2 (what the generated `invoke` does with the arguments), §4 (a
  call with no arms), §5 (the spawn on the pool) and §9 (what a call answers when it cannot
  answer), and RFC-0070 §1 (how a stream starts), §2 (`complete`, and what unmounting
  cancels) and §4 (a command's arguments).
- **Authority:** the implementation, and the tests named against each correction below.

---

RFC-0028 describes the call that goes well: the arguments convert, the method runs, its
answer comes back. It says nothing of the method that panics, of the argument that does not
fit, or of which of two calls goes first, and the implementation had answered each by
accident. This erratum states the rules.

## 1. Calls start in the order they are made (RFC-0028 §5, RFC-0070 §1)

§5 has the logic thread hand each call to the pool as a task of its own. The pool runs its
tasks in whatever order it likes, so `notes.add("a")` and `notes.add("b")` in one action
could reach the controller either way round. A stream was started inside its task, so it had
no order with the calls around it at all.

**Correction.** Each call and each stream takes a place in its controller's line on the logic
thread, and its task waits for its turn before it polls the controller's future. The turn
passes to the next call when this one reaches its first `.await`, or its end; for a stream,
also at its first item. So:

- what a method does before it first waits, which for a synchronous method is all of it, is
  done before the next call's method begins;
- past that point calls overlap as they did.

The order is that of the calls of one controller. Two controllers share no state the engine
knows of, so a slow method of one never holds up the other.

A method that blocks its thread reaches no `.await`, and may not hold up every call of its
controller after it. It is waited for 50 ms, and then the next call begins beside it. Without the `runtime-io`
feature the pool has no timer, and such a method is waited for until it ends.

`Controller::invoke_stream` is called on the logic thread, as `invoke` is. A controller
written by hand that worked before returning its stream has to move that work into it.

Covered by `calls_made_in_one_action_run_in_that_order`,
`asynchronous_calls_begin_in_the_order_they_were_made`,
`streams_begin_in_order_with_the_calls_around_them`, `calls_that_have_begun_overlap` and
`a_method_that_blocks_its_thread_does_not_hold_up_the_next_call`.

## 2. A method that panics answers (RFC-0028 §9)

§9 promises "never a panic" for a method that does not exist. One that exists and panics took
its task down with it: no reply was sent, neither arm ran, and the continuation stayed in the
table for as long as the app did.

**Correction.** The panic is caught, and the call answers its `err` arm with a record of
`kind: "panicked"` and a `message` with the method and what the panic said. It is caught
before the method's first `.await` and after it, and in a stream, which gives the items it
had already sent, then the error, and is over. The pool and every other call go on.

Covered by `a_method_that_panics_answers_with_an_error`,
`a_method_that_panics_after_awaiting_answers_with_an_error`,
`a_stream_that_panics_ends_with_an_error`,
`a_stream_method_that_panics_before_its_stream_ends_with_an_error`,
`what_a_feed_sent_before_it_panicked_is_read_first` and
`the_pool_keeps_working_after_many_panics`.

## 3. Arguments that do not fit are refused (RFC-0028 §2, RFC-0070 §4)

§2 converts the arguments with `FromHostValue`, which always gives a value. An integer past
the end of its type wrapped, so 300 reached a `u8` as 44; a missing argument was the type's
empty value; and one too many was dropped.

**Correction.** A call the method cannot take does not run it. It answers with a record of
`kind: "bad_argument"`, a `message` that names the method and the argument, and a `path` that
says where the value is (`level`, `size.width`, `levels[2]`, or empty for too many
arguments). Refused are:

- a number past the end of an integer type, wherever it is in the argument, after its
  fraction is cut off;
- more arguments than the method has parameters;
- fewer, except that the last parameters may be left out when they are an `Option`.

A value of another shape is still the type's empty value. A command of a native view is held
to the same. A prop and a platform view's command have nobody to answer, so they get the
nearest number the type has.

In Rust, `FromHostValue` gains `try_from_host` and `left_out`, both provided, and
`bridge::Arguments` makes these checks for a controller written by hand.

Covered by `a_number_its_type_cannot_hold_is_refused_and_the_method_does_not_run`,
`the_wrong_number_of_arguments_is_refused_and_the_method_does_not_run`,
`a_last_option_may_be_left_out`,
`a_number_a_field_cannot_hold_refuses_the_record_and_says_where`,
`a_number_a_command_cannot_hold_is_an_error_reply_and_it_does_not_run` and
`a_conversion_that_cannot_refuse_gives_the_nearest_number`.

## 4. A call with no arms still reports its error (RFC-0028 §4)

§4 calls a call with neither arm "fire-and-forget". Its error was forgotten with it, while a
call with only an `ok` arm reported the same error as `ControllerCallFailed`.

**Correction.** Both report it. Leaving the arms out says that the view does not need the
answer, not that a failure does not matter. `err e => {}` says that.

Unmounting its block does not cancel a call with no arms, though RFC-0070 §2 says every call:
it is the write a screen makes as it closes. Its error is reported even then.

Covered by `a_failure_is_reported_the_same_way_with_no_arms_as_with_only_ok` and
`a_failure_with_no_arms_is_reported_after_its_block_is_gone`.

## 5. `complete` is not for a stream (RFC-0070 §2)

§2 lets a call marked `#[byard(complete)]` outlive its block, for a write that must not be cut
short. On a stream the mark was accepted, and the stream could then be stopped by nothing but
its own end: every visit to the screen left one more running.

**Correction.** `#[byard(complete)]` on a method that returns a stream is a compile error. A
controller written by hand that says it of a stream is not believed: a stream always stops
with its block.

Covered by `a_stream_cannot_be_marked_complete` and
`a_stream_stops_with_its_block_even_marked_complete`.

## 6. The built-in capabilities are checked (RFC-0028 §9)

§9 lists `UnknownControllerMethod` for a misspelt method. An app's own controller is Rust the
checker cannot see, so its calls are still checked when they run. `Http`, `Json`, `Store` and
`System` are the engine's own, and of those only `System` had its methods known.

**Correction.** `byard check` reports a method a built-in capability does not have as
`UnknownMethod`, the error a list or a text already gives, with the nearest name, and a wrong
number of arguments as `ArityMismatch`. The methods are listed in `cap::methods_of`. A type of
the program's own with the name of a capability is not taken for it.

Covered by `a_misspelt_method_of_a_built_in_capability_is_reported`,
`the_wrong_number_of_arguments_to_a_built_in_capability_is_reported`,
`a_context_with_the_name_of_a_capability_is_not_taken_for_it` and
`every_method_listed_for_a_capability_is_one_it_answers`.
