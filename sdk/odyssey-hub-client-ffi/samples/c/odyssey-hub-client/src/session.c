// What a game does with the SDK: one update per frame, then it reads where every tracker aims and
// takes the shots. It connects by itself, also when Odyssey Desktop starts later or restarts.
#ifndef _WIN32
#define _DEFAULT_SOURCE /* for nanosleep, and a signal handler that works more than once */
#endif
#include <ohc.h>

#include <signal.h>
#include <stdio.h>
#ifdef _WIN32
#include <windows.h>
static void sleep_ms(unsigned ms) { Sleep(ms); }
#else
#include <time.h>
static void sleep_ms(unsigned ms) {
    struct timespec ts = {ms / 1000, (ms % 1000) * 1000000L};
    nanosleep(&ts, NULL);
}
#endif

static volatile sig_atomic_t running = 1;

static void stop(int signal) {
    (void)signal;
    running = 0;
}

static void print_desktop(enum ohc_Desktop desktop) {
    switch (desktop) {
    case OHC_DESKTOP_NOT_RUNNING:
        puts("Start Odyssey Desktop");
        break;
    case OHC_DESKTOP_TOO_OLD:
        puts("Update Odyssey Desktop");
        break;
    case OHC_DESKTOP_CONNECTED:
        puts("Connected to Odyssey Desktop");
        break;
    }
}

static void play_frame(struct ohc_Session *session) {
    uintptr_t len;
    const struct ohc_Device *devices = session_devices(session, &len);
    for (uintptr_t i = 0; i < len; i++) {
        struct ohc_TrackingEvent aim;
        if (session_aim(session, devices[i].uuid, &aim)) {
            printf("%s aims at (%.3f, %.3f) on screen %u\n", (const char *)devices[i].name, aim.aimpoint.x,
                   aim.aimpoint.y, aim.screen_id);
        }
    }

    struct ohc_SessionEvent event;
    while (session_next_event(session, &event)) {
        if (event.tag != OHC_SESSION_EVENT_SHOT) {
            continue;
        }
        if (event.shot.has_aim) {
            printf("Shot at (%.3f, %.3f)\n", event.shot.aim.aimpoint.x, event.shot.aim.aimpoint.y);
        } else {
            puts("Shot past every screen");
        }
    }
}

int main(void) {
    signal(SIGINT, stop);
    signal(SIGTERM, stop);
    struct ohc_Session *session = session_new(OHC_VERSION);
    if (session == NULL) {
        return 1;
    }

    enum ohc_Desktop desktop = session_desktop(session);
    print_desktop(desktop);
    while (running) {
        session_update(session);
        if (session_desktop(session) != desktop) {
            desktop = session_desktop(session);
            print_desktop(desktop);
        }
        play_frame(session);
        sleep_ms(16);
    }

    session_free(session);
    return 0;
}
