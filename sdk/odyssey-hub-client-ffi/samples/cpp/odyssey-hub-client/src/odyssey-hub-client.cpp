// Connects to Odyssey Desktop and prints the devices and their events until the connection ends.
#include <ohc.hpp>

#include <cstdio>
#include <future>
#include <memory>

// Passes a promise to the SDK, which frees it after the last callback.
static ohc::UserObj userdata(std::promise<bool> promise) {
    return {new std::promise<bool>(std::move(promise)),
            [](void *promise) { delete static_cast<std::promise<bool> *>(promise); }};
}

static void print_uuid(const ohc::Device &device) {
    const uint8_t *uuid = device.uuid;
    std::printf("%02x:%02x:%02x:%02x:%02x:%02x", uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5]);
}

static void print_device_event(const ohc::DeviceEvent &event) {
    using Kind = ohc::DeviceEventKind::Tag;

    // IMU events arrive hundreds of times a second and would hide the others.
    if (event.kind.tag == Kind::IMU_EVENT) {
        return;
    }
    std::printf("Device ");
    print_uuid(event.device);

    switch (event.kind.tag) {
    case Kind::TRACKING_EVENT: {
        const ohc::TrackingEvent &tracking = event.kind.TRACKING_EVENT._0;
        std::printf(": aimpoint (%.3f, %.3f) on screen %u\n", tracking.aimpoint.x, tracking.aimpoint.y,
                    tracking.screen_id);
        break;
    }
    case Kind::IMPACT_EVENT:
        std::puts(": impact");
        break;
    case Kind::ZERO_RESULT:
        std::puts(event.kind.ZERO_RESULT._0 ? ": zeroed" : ": could not zero");
        break;
    case Kind::STATE_CHANGED:
        std::puts(": state changed");
        break;
    case Kind::BATTERY_EVENT:
        std::printf(": battery at %u%%\n", event.kind.BATTERY_EVENT._0.percent);
        break;
    default:
        std::puts(": other event");
        break;
    }
}

// The SDK calls the callbacks on its own threads. What they get is only valid until they return.
static void on_connect(void *connected, const ohc::Error *error) {
    if (error) {
        std::printf("Could not connect to Odyssey Desktop: %s\n", error->message);
    }
    static_cast<std::promise<bool> *>(connected)->set_value(!error);
}

static void on_devices(void *, const ohc::Error *error, const ohc::Device *devices, uintptr_t len) {
    if (error) {
        return;
    }
    std::printf("%zu devices\n", static_cast<size_t>(len));
    for (uintptr_t i = 0; i < len; i++) {
        std::printf("  ");
        print_uuid(devices[i]);
        std::printf(" with firmware %u.%u.%u\n", devices[i].firmware_version[0], devices[i].firmware_version[1],
                    devices[i].firmware_version[2]);
    }
}

static void on_event(void *ended, const ohc::Error *error, const ohc::Event *event) {
    if (error) {
        std::printf("The connection to Odyssey Desktop ended: %s\n", error->message);
        static_cast<std::promise<bool> *>(ended)->set_value(true);
        return;
    }
    if (event->tag == ohc::Event::Tag::DEVICE_EVENT) {
        print_device_event(event->DEVICE_EVENT._0);
    }
}

int main() {
    std::unique_ptr<ohc::Handle, decltype(&ohc::rt_free)> handle(ohc::rt_init(OHC_VERSION), ohc::rt_free);
    if (!handle) {
        return 1;
    }
    std::unique_ptr<ohc::Client, decltype(&ohc::client_free)> client(ohc::client_new(), ohc::client_free);
    using Subscription = std::unique_ptr<ohc::Subscription, decltype(&ohc::subscription_free)>;

    std::promise<bool> connect;
    std::future<bool> connected = connect.get_future();
    ohc::client_connect(handle.get(), client.get(), userdata(std::move(connect)), on_connect);
    if (!connected.get()) {
        return 0;
    }

    std::promise<bool> end;
    std::future<bool> ended = end.get_future();
    Subscription devices(ohc::client_subscribe_device_list(handle.get(), client.get(), {nullptr, nullptr}, on_devices),
                         ohc::subscription_free);
    Subscription events(ohc::client_subscribe_events(handle.get(), client.get(), userdata(std::move(end)), on_event),
                        ohc::subscription_free);
    ended.wait();
    return 0;
}
