# trace-session-report

Kind: find a fault from a failing run. Domain: log processing (grouping events into user sessions). Difficulty: easy. 170 lines.

The fault: `buildSessions` handles the lines in the order they appear in the log. The header explains that the log is in time order only inside one collector's batch, and that a user can move between collectors, so a user's events can appear out of time order. Rule 1 says a user's events are taken in order of time (equal times in log order). When an earlier event arrives after a later one, the session's end moves backwards; if that was the session's last event, the length is negative and the report throws. More often the session just gets a wrong start, length, first action or last action, or is split in the wrong place, without any error.

In `failing-input.txt` (1,407 lines) 34 events are behind an earlier line of the same user, and one of them produces the negative length. The crash is in the report, after all input has been read.

The fix is to put the events in time order before building sessions, keeping log order for equal times (a stable sort by time, per user or over the whole log). Taking the absolute value, dropping late events, or swapping start and end all give wrong sessions and fail the hidden check, because the check compares every session line.

Hidden input: 5,222 lines made by `_work/gen/sessions.mjs` with seed 23 (90 users, 62 late events, 22 malformed lines that must be skipped and counted). The generator computes the report itself from the true order of events, and its result is identical to the reference solution's output for both inputs.
