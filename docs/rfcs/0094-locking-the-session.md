# RFC-0094: Locking the session

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2027-01-01
- **Last updated:** 2027-01-01
- **Depends on:** RFC-0068 (panels, `screens`), RFC-0080 (secret parameters),
  RFC-0083 (services, which leaves the lock screen out).

---

## Summary

A `Panel` in the `lock` layer locks the session with `ext-session-lock-v1` and covers
its screen. The session is locked for as long as the program has one. A service, `Login`,
asks PAM whether a password is the one of the person who is here.

## Motivation

`Power.lock()` tells the session's lock screen to lock, and a shell written in Byld could
not be that lock screen. A panel in the `overlay` layer with every key looks like one and
is not: it goes with the program, and what is under it is one crash away.

## Guide-level explanation

```byld
when locked {
    for s in screens key s.name {
        Panel #[screen: s, layer: lock, close => locked = false] {
            TextField #[bind: word, secret: true, autofocus: true, submit(text) =>
                login.check(text) ok _ => { locked = false } err e => { wrong = e.message }]
        }
    }
}
```

The chapters on [panels](../guide/src/panels.md#locking-the-session) and on
[the desktop](../guide/src/desktop.md#login) say the rest.

## Reference-level explanation

**The panel.** `layer: lock` has all four anchors, every key and every press, and covers
what others reserved. Writing any of those, a size or a margin with it is an
`InvalidAttributeCombination`. Going to or from `lock` makes the surface again. An overlay
in it is drawn inside it: the protocol has no popups there.

**When it is locked.** The first lock panel asks for the lock, and the surfaces follow at
once, which is what lets the compositor show them in the same frame it hides the rest.
Each screen takes one. A second panel for the same screen waits for the first to go, since
the protocol ends the connection of a client that asks for two.

**When it is not.** Only the program's own word unlocks: it dropped a lock panel whose
screen is connected, and none is left. A panel that goes with its screen is not that word,
so unplugging the only monitor leaves the session locked and the next one is covered. A
compositor that has not finished locking is waited for. Nothing unlocks as the program
ends, by any way out: the protocol keeps the session locked when its client goes.

**When it is refused.** The compositor has no such protocol, or another program has the
session locked. The `close =>` of each lock panel runs, and a line says why on the
standard error.

**The password.** `Login.check` opens `libpam.so.0` when it is first called, so a system
without it runs the rest, and asks on a thread that may wait: a wrong password takes
seconds by design. The rules are `/etc/pam.d/byard` if it is there and else `login`. The
person is the one of the process's own user id and never of its environment. What the
modules say is given back with the error. The copies the service makes of the password are
written over when it ends, and the parameter is a secret one, kept from logs and tools.

## Drawbacks

Libpam is C, and talking to it takes `unsafe`. It is in one file, `login/pam.rs`.

A view decides when to unlock, so a mistake in it can unlock. What the platform can hold
is that no crash, no unplugged screen and no end of the program does.

## Rationale and alternatives

- **An element of its own**, `LockScreen`. It would take the same attributes and rules as a
  panel, and a program would still need one per screen.
- **`lock()` and `unlock()` on a service**, with panels apart from it. Two things to keep
  in step, where the tree already says whether there is a lock screen.
- **`unix_chkpwd`** in place of PAM. It knows of no fingerprint, no encrypted home and no
  limit of tries.

## Prior art

swaylock and hyprlock are programs of their own on the same protocol. Quickshell has
`WlSessionLock`, with a `locked` property and one surface per screen that it makes itself,
and `PamContext`.

## Resolved questions

### Q1, whether a reload of the program's files unlocks

It does, as it loses the `var`s. Keeping the panels across a reload would show a lock
screen that answers to nothing if the new files do not run. The guide says to keep
`locked` in a `Store`.

## Future possibilities

A conversation with PAM of more than one question, for a code after the password.
