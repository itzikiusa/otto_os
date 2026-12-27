// Screens of another Mac: the C boundary between Rust (src/screen/) and
// AppKit (screen_host.m on the controlled Mac, screen_view.m on the viewing one).
// JSON strings are UTF-8 and valid only during the call. "Any thread" callbacks
// come from capture, encoder, decoder or main threads: Rust must not block in them.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Picture flags. A key picture's data starts with its parameter sets:
// u8 count, then for each u16 big-endian length + bytes; then the AVCC picture.
enum { OTTO_PIC_KEY = 1, OTTO_PIC_HEVC = 2, OTTO_PIC_REFINED = 4 };

// Input kinds. x, y: 0..1 within the picture. flags: CGEventFlags.
//   MOVE; DOWN/UP a=button b=clicks; SCROLL a=dy b=dx c=phase d=momentum;
//   KEY a=code b=1 down, 0 up, c=1 repeat, d=1 Lock Screen, whatever the code is;
//   FLAGS a=code b=1 down, 0 up.
enum { OTTO_IN_MOVE = 1, OTTO_IN_DOWN, OTTO_IN_UP, OTTO_IN_SCROLL, OTTO_IN_KEY, OTTO_IN_FLAGS };

// ---- the controlled Mac (screen_host.m) -------------------------------------
// One session at a time; calls for another session do nothing. Any thread.
// apps: JSON array of bundle ids, or NULL for every screen and app.
void otto_host_open(uint64_t session, const char *apps);
void otto_host_show(uint64_t session, const char *target, int32_t max_side);
void otto_host_key(uint64_t session);
void otto_host_bitrate(uint64_t session, int32_t bits_per_second);
// Pictures are dropped before encoding while the network is behind.
void otto_host_behind(uint64_t session, bool behind);
void otto_host_input(uint64_t session, uint32_t input, uint32_t kind, float x, float y,
                     int32_t a, int32_t b, int32_t c, int32_t d, uint64_t flags);
void otto_host_release(uint64_t session);  // lets go of every held key and button
void otto_host_clipboard(uint64_t session, bool on, const char *text);  // text may be NULL
// relock 0: do not lock, but a lock this session took over is owed on, as with 2.
// 1: lock this Mac again if it was unlocked from afar.
// 2: the same computer opens another session, which takes that lock over; if none
// comes within 10 s, the Mac is locked then. 1 for a session that is not open
// (such as 0, when Otto quits) locks at once if a lock is still owed.
void otto_host_close(uint64_t session, int32_t relock);
// The last call before Otto quits, after the closes. Locks this Mac if a session
// left a lock that has not happened yet, and waits for it, 500 ms at most.
void otto_host_quit(void);
char *otto_host_permissions(void);  // desktop.rs Permissions as JSON; free() it
void otto_host_ask(int32_t what);   // 0 screen recording, 1 mouse and keyboard
// Touch ID or this Mac's password. Answers once through otto_host_confirmed.
void otto_host_confirm(uint64_t id, const char *reason);

extern void otto_host_picture(uint64_t session, const uint8_t *data, size_t length, uint8_t flags,
                              uint64_t captured_ns, uint32_t took_us, uint32_t input);
extern void otto_host_state(uint64_t session, const char *json);    // msg.rs HostState
extern void otto_host_cursor(uint64_t session, const char *json);   // msg.rs HostMsg::Cursor
extern void otto_host_copied(uint64_t session, const char *text);
extern void otto_host_confirmed(uint64_t id, bool ok, const char *error);
// The person used macOS's own Stop Sharing: the same as Stop in Otto's menu.
extern void otto_host_stopped(uint64_t session);
// unlock.rs: who unlocked this Mac. 0 the person here, 1 the viewer, 2 the viewer
// unless the person here does something now.
extern int32_t otto_unlock_who(uint64_t sent, uint64_t person, uint64_t now);
extern uint64_t otto_unlock_until(uint64_t sent, uint64_t person, uint64_t now);

// ---- the viewing Mac (screen_view.m) ----------------------------------------
// Main thread only, except otto_view_picture.
bool otto_view_open(uint64_t view, void *window, double x, double y, double width, double height);
void otto_view_bounds(uint64_t view, double x, double y, double width, double height);
void otto_view_visible(uint64_t view, bool visible);
void otto_view_focus(uint64_t view);
// actual: one picture pixel on one screen pixel, else fit.
void otto_view_options(uint64_t view, bool view_only, bool all_shortcuts, bool actual);
// Dims the last picture under this line; NULL shows it normally again.
void otto_view_status(uint64_t view, const char *text);
void otto_view_cursor(uint64_t view, const char *json);
char *otto_view_snapshot(uint64_t view);  // data:image/jpeg;base64,… ; free() it
// Call before the Show message goes out, and again if HostState.showing turns out
// to be another target. Puts that target's last picture up at once; pictures and
// the mouse wait for the next key picture, 1.5 s at most; keys go on. The same target: no effect.
void otto_view_target(uint64_t view, const char *target);
void otto_view_close(uint64_t view);
void otto_view_picture(uint64_t view, uint32_t picture, const uint8_t *data, size_t length, uint8_t flags);

extern void otto_view_input(uint64_t view, uint32_t kind, float x, float y,
                            int32_t a, int32_t b, int32_t c, int32_t d, uint64_t flags);
// at_ns: CLOCK_UPTIME_RAW when it reached the glass, 0 when it never did.
extern void otto_view_shown(uint64_t view, uint32_t picture, uint64_t decoded_ns, uint64_t at_ns);
extern void otto_view_broken(uint64_t view);  // cannot decode: a key picture is needed
// previous, next, 1 to 9, leave, fullscreen: chords kept for this Mac.
extern void otto_view_chord(uint64_t view, const char *chord);
extern void otto_view_copied(uint64_t view, const char *text);
// Only while all_shortcuts is on: whether macOS lets Otto take its own shortcuts
// too. Main thread, from otto_view_options, and again when that changes.
extern void otto_view_grab(uint64_t view, bool on);
void otto_view_clipboard(uint64_t view, bool on, const char *text);
