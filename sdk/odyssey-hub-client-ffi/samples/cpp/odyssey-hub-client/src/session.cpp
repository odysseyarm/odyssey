// What a game does with the SDK: one update per frame, then it reads where every tracker aims and
// takes the shots. It connects by itself, also when Odyssey Desktop starts later or restarts.
#include <ohc_extras.hpp>

#include <chrono>
#include <csignal>
#include <cstdio>
#include <thread>

static volatile std::sig_atomic_t running = 1;

static void print_desktop(ohc::Desktop desktop) {
    switch (desktop) {
    case ohc::Desktop::NOT_RUNNING:
        std::puts("Start Odyssey Desktop");
        break;
    case ohc::Desktop::TOO_OLD:
        std::puts("Update Odyssey Desktop");
        break;
    case ohc::Desktop::CONNECTED:
        std::puts("Connected to Odyssey Desktop");
        break;
    }
}

static void play_frame(ohc::extras::Session &session) {
    for (const ohc::Device &device : session.devices()) {
        ohc::TrackingEvent aim;
        if (session.aim(device.uuid, aim)) {
            std::printf("%s aims at (%.3f, %.3f) on screen %u\n", reinterpret_cast<const char *>(device.name),
                        aim.aimpoint.x, aim.aimpoint.y, aim.screen_id);
        }
    }

    ohc::SessionEvent event;
    while (session.next_event(event)) {
        if (event.tag != ohc::SessionEvent::Tag::SHOT) {
            continue;
        }
        const ohc::Shot &shot = event.SHOT._0;
        if (shot.has_aim) {
            std::printf("Shot at (%.3f, %.3f)\n", shot.aim.aimpoint.x, shot.aim.aimpoint.y);
        } else {
            std::puts("Shot past every screen");
        }
    }
}

int main() {
    std::signal(SIGINT, [](int) { running = 0; });
    std::signal(SIGTERM, [](int) { running = 0; });
    ohc::extras::Session session;
    if (!session) {
        return 1;
    }

    ohc::Desktop desktop = session.desktop();
    print_desktop(desktop);
    while (running) {
        session.update();
        if (session.desktop() != desktop) {
            desktop = session.desktop();
            print_desktop(desktop);
        }
        play_frame(session);
        std::this_thread::sleep_for(std::chrono::milliseconds(16));
    }
    return 0;
}
