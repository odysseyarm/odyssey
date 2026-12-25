// Connects to Odyssey Desktop and prints the events of every tracker until the connection ends.
#ifndef _WIN32
#define _POSIX_C_SOURCE 199309L /* for nanosleep */
#endif
#include <ohc.h>

#include <stdatomic.h>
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

static atomic_bool done = false;

struct State {
    struct ohc_Handle *handle;
    struct ohc_Client *client;
};

static void print_device_event(const struct ohc_DeviceEvent *event) {
    // IMU events arrive hundreds of times a second and would hide the others.
    if (event->kind.tag == OHC_DEVICE_EVENT_KIND_IMU_EVENT) {
        return;
    }
    const uint8_t *uuid = event->device.uuid;
    printf("Device %02x:%02x:%02x:%02x:%02x:%02x: ", uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5]);

    switch (event->kind.tag) {
    case OHC_DEVICE_EVENT_KIND_TRACKING_EVENT: {
        const struct ohc_TrackingEvent *tracking = &event->kind.tracking_event;
        printf("aimpoint (%.3f, %.3f) on screen %u\n", tracking->aimpoint.x, tracking->aimpoint.y, tracking->screen_id);
        break;
    }
    case OHC_DEVICE_EVENT_KIND_IMPACT_EVENT:
        puts("impact");
        break;
    case OHC_DEVICE_EVENT_KIND_ZERO_RESULT:
        puts(event->kind.zero_result ? "zeroed" : "could not zero");
        break;
    case OHC_DEVICE_EVENT_KIND_SAVE_ZERO_RESULT:
        puts(event->kind.save_zero_result ? "zero saved" : "could not save the zero");
        break;
    case OHC_DEVICE_EVENT_KIND_STATE_CHANGED:
        puts("state changed");
        break;
    default:
        puts("other event");
        break;
    }
}

// The SDK calls the callbacks on its own threads.
static void on_event(struct ohc_UserObj userdata, enum ohc_ClientError error, struct ohc_Event event) {
    (void)userdata;
    if (error != OHC_CLIENT_ERROR_NONE) {
        puts("The connection to Odyssey Desktop ended");
        atomic_store(&done, true);
        return;
    }
    if (event.tag == OHC_EVENT_DEVICE_EVENT) {
        print_device_event(&event.device_event);
    }
}

static void on_connect(struct ohc_UserObj userdata, enum ohc_ClientError error) {
    const struct State *state = userdata.ptr;
    if (error != OHC_CLIENT_ERROR_NONE) {
        puts("Could not connect to Odyssey Desktop");
        atomic_store(&done, true);
        return;
    }
    client_start_stream(state->handle, state->client, (struct ohc_UserObj){NULL}, on_event);
}

int main(void) {
    struct ohc_Handle *handle = rt_init();
    struct ohc_Client *client = client_new();
    struct State state = {handle, client};
    client_connect(handle, client, (struct ohc_UserObj){&state}, on_connect);
    while (!atomic_load(&done)) {
        sleep_ms(10);
    }
    client_free(client);
    rt_free(handle);
    return 0;
}
