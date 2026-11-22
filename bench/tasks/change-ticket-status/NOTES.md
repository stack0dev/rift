# change-ticket-status

Kind: change an interface with many callers. Domain: support tickets. Difficulty: hard. Four files; the status is read or written in about 25 places.

The change: a status stops being a text (`waiting:customer`, `closed:duplicate:T1`) and becomes a value with five cases (open, in_progress, waiting with a party, closed with a resolution, duplicate with a ticket id). The stored text and every printed text stay the same; `parseStatus` and `formatStatus` convert.

What the type checker forces: the string operations (`startsWith`, `split`, `slice`), comparisons with string literals, the places that build a status text.

What it does not force. These all still compile in TypeScript when the status is an object, and silently change behavior, because they compare or key by identity:

- `applyAction`: `next === ticket.status` decides "unchanged". With objects it is never true, so repeated actions are logged as changes.
- `reclassifications`: `entry.from !== entry.to`.
- `distinctStatusCount`: a set of statuses.
- `sameColumn`: `a.status === b.status`.
- `renderBoard`: the sort (`a.status < b.status`), the column break (`ticket.status !== column`) and the heading (`[${ticket.status}]`).
- `countByStatus`: must keep text keys.
- `formatLogEntry` and `formatTicket`: interpolate the status into text.

A language with structural equality on such values removes some of these traps; the porter should keep the task and accept that it is easier there. In such a language the heading and the keys of `countByStatus` still need the text form.

The check prints the round trip of 8 status texts, refusal of 13 bad texts, 13 tickets through every query, the board, 32 workflow actions with their outcomes (and whether a refused or unchanged action touched anything), the log, and the final state. It fails on the starter at the type check.

One line of `expected.txt` ends with a space ("duplicates of T2: ", a list with no entries).
