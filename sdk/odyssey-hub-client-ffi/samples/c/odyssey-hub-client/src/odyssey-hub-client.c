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

enum Status { CONNECTING, CONNECTED, ENDED };

static atomic_int status = CONNECTING;

static void wait_while(enum Status current) {
    while (atomic_load(&status) == (int)current) {
        sleep_ms(10);
    }
}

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
    case OHC_DEVICE_EVENT_KIND_BATTERY_EVENT:
        printf("battery at %u%%\n", event->kind.battery_event.percent);
        break;
    default:
        puts("other event");
        break;
    }
}

// The SDK calls the callbacks on its own threads. What they get is only valid until they return.
static void on_event(void *userdata, const struct ohc_Error *error, const struct ohc_Event *event) {
    (void)userdata;
    if (error != NULL) {
        printf("The connection to Odyssey Desktop ended: %s\n", error->message);
        atomic_store(&status, ENDED);
        return;
    }
    if (event->tag == OHC_EVENT_DEVICE_EVENT) {
        print_device_event(&event->device_event);
    }
}

static void on_connect(void *userdata, const struct ohc_Error *error) {
    (void)userdata;
    if (error != NULL) {
        printf("Could not connect to Odyssey Desktop: %s\n", error->message);
    }
    atomic_store(&status, error == NULL ? CONNECTED : ENDED);
}

int main(void) {
    struct ohc_Handle *handle = rt_init(OHC_VERSION);
    if (handle == NULL) {
        return 1;
    }
    struct ohc_Client *client = client_new();
    const struct ohc_UserObj no_userdata = {NULL, NULL};

    client_connect(handle, client, no_userdata, on_connect);
    wait_while(CONNECTING);
    if (atomic_load(&status) == CONNECTED) {
        struct ohc_Subscription *events = client_subscribe_events(handle, client, no_userdata, on_event);
        wait_while(CONNECTED);
        subscription_free(events);
    }

    client_free(client);
    rt_free(handle);
    return 0;
}
