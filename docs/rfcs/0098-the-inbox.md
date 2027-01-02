# RFC-0098: The inbox

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2027-01-01
- **Last updated:** 2027-01-01
- **Depends on:** RFC-0070 (streams), RFC-0083 (the services of a desktop).

---

## Summary

A service of the desktop, `Mail`, has the newest letters of the person's accounts, and is told
of each new one as it arrives. A view can read a letter, save its files, and archive it. It
does not write letters.

## Motivation

A shell that shows what needs a person has to know that they have mail. Until now that took a
program of its own, started with `Processes` and asked again every few minutes.

## Guide-level explanation

```byld
on mount => mail.inbox() each now => letters = now
on mount => mail.arrivals() each m => notice = "{m.from}: {m.subject}"
```

The chapter on [the desktop](../guide/src/desktop.md#mail) says the rest.

## Reference-level explanation

### 1. Whose mail it is

The accounts are in `byard/mail.toml` among the settings of the person, and not in the
project: a shell is given to others, and mail is not. Every Byard program that has `Mail` in
its `[desktop] services` finds the same accounts there. Naming the service is the permission,
as it is with `Notifications`.

The file has no password in it. It names a program that writes one, as `pass` or
`secret-tool` do, so the password stays where the person keeps the others. What it writes is
held as long as it takes to enter, and its room is cleared. With `oauth = true` it is a token.

### 2. The session

Each account has one connection to its IMAP server, over TLS with the roots every other
connection of Byard has, and only while something reads the inbox. It is a task on the pool
controllers run on.

It reads the sender, the subject and the flags of the hundred newest letters, and then asks the
server to tell what happens (`IDLE`). While nothing does, nothing is sent and nothing wakes,
but for one line every 25 minutes, which servers want. The system notices that the network went
and ends the connection, and another is made, after 5 seconds at first and 5 minutes at most.
A server that did not let the person in is not tried again for half an hour, because many lock
an account that insists, unless a view calls `retry()` or the file changes.

### 3. A letter

A list needs four lines of each letter, and those are what is asked for. To read one, the
server is asked how it is made, and then for its words alone. A letter with 20 MB of pictures
costs what its text does. Of one that is only a page the text is taken, by its lines, and
nothing in it is fetched, so who sent it does not learn that it was read.

A file is asked for by half megabytes and written as it comes, among what the person
downloads. Its name cannot lead elsewhere or hide it, and no file is written over.

### 4. What changes

`markRead`, `star`, `archive` and `trash` are asked of the server, and the list changes when it
says that they were done. The folders for what leaves the inbox are those the server says
(RFC 6154). One where every letter is in a single folder, as Gmail, archives by leaving the
inbox.

## What was measured

With a Dovecot on the same computer and an inbox of 133 letters, a program that shows how many
there are takes 4 MB more than one that shows a number it was given. While nothing arrives it
wakes as often as the other, which is never. Reading a letter and saving two files of 5 MB left
it with 9 MB more.

## Drawbacks

Reading mail is a protocol with forty years of servers, and this speaks the part of it that
those of today share.

## Rationale and alternatives

- **The crate `async-imap`.** It brings another way to wait and a parser of all of IMAP. What a
  list needs is a reader of its values, some 250 lines.
- **Asking again every few minutes.** It wakes a laptop all day to learn nothing.
- **The accounts of the desktop (GNOME Online Accounts, KDE).** They would spare the person the
  file, and only in those desktops. They can be another place to read accounts from.
- **The password in the project, or in the file.** The project is shared and the file is
  copied with the others.

## Unresolved questions

- Writing and answering letters.
- Folders other than the inbox, and looking for a letter.
- `STARTTLS`, and servers whose certificate the public roots do not know, as some of a company
  are.
- Pages with their pictures and colours, which a `WebView` could show.
