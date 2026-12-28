#ifndef OHC_EXTRAS_HPP
#define OHC_EXTRAS_HPP

#include <cstddef>
#include <cstdint>
#include <memory>
#include <ohc.hpp>

/// Since: FFI SDK 0.1.0 (earliest tagged release).
namespace ohc {
/// Since: FFI SDK 0.1.0 (earliest tagged release).
namespace extras {

/// Since: FFI SDK 0.1.0 (earliest tagged release).
class TrackingHistory {
public:
    /// Since: FFI SDK 0.1.0 (earliest tagged release).
    explicit TrackingHistory(uint32_t capacity) {
        ptr = tracking_history_new(capacity);
    }

    /// Since: FFI SDK 0.1.0 (earliest tagged release).
    ~TrackingHistory() {
        if (ptr) {
            tracking_history_free(ptr);
            ptr = nullptr;
        }
    }

    /// Since: FFI SDK 0.1.0 (earliest tagged release).
    void push(const TrackingEvent& event) {
        tracking_history_push(ptr, event);
    }

    /// Since: FFI SDK 0.1.0 (earliest tagged release).
    bool latest(TrackingEvent& out) {
        return tracking_history_latest(ptr, &out);
    }

    /// Since: FFI SDK 0.1.0 (earliest tagged release).
    bool get_closest(uint32_t timestamp, TrackingEvent& out) {
        return tracking_history_get_closest(ptr, timestamp, &out);
    }

    /// Since: FFI SDK 0.1.0 (earliest tagged release).
    TrackingHistory(const TrackingHistory&) = delete;
    /// Since: FFI SDK 0.1.0 (earliest tagged release).
    TrackingHistory& operator=(const TrackingHistory&) = delete;

private:
    ohc::TrackingHistory* ptr = nullptr;
};

/// An array that a `Session` lends until its next update.
///
/// Since: Unreleased.
template <typename T>
class List {
public:
    /// Since: Unreleased.
    List(const T* first, uintptr_t len) : first(first), len(len) {}

    /// Since: Unreleased.
    const T* begin() const { return first; }
    /// Since: Unreleased.
    const T* end() const { return first + len; }
    /// Since: Unreleased.
    std::size_t size() const { return len; }
    /// Since: Unreleased.
    const T& operator[](std::size_t index) const { return first[index]; }

private:
    const T* first;
    uintptr_t len;
};

/// A connection to Odyssey Desktop for an app with a loop, such as a game. Its methods are the
/// `session_` functions, where their documentation is.
///
/// Since: Unreleased.
class Session {
public:
    /// Starts to connect in the background. Check that the session is `true` before you use it.
    ///
    /// Since: Unreleased.
    Session() : ptr(session_new(OHC_VERSION), session_free) {}

    /// `false` if `session_new` returned null.
    ///
    /// Since: Unreleased.
    explicit operator bool() const { return static_cast<bool>(ptr); }

    /// Since: Unreleased.
    void update() { session_update(ptr.get()); }

    /// Since: Unreleased.
    Desktop desktop() const { return session_desktop(ptr.get()); }

    /// Since: Unreleased.
    List<Device> devices() const {
        uintptr_t len = 0;
        const Device* first = session_devices(ptr.get(), &len);
        return {first, len};
    }

    /// Since: Unreleased.
    List<ScreenInfo> screens() const {
        uintptr_t len = 0;
        const ScreenInfo* first = session_screens(ptr.get(), &len);
        return {first, len};
    }

    /// Since: Unreleased.
    bool aim(const uint8_t (&device)[6], TrackingEvent& out) const {
        return session_aim(ptr.get(), device, &out);
    }

    /// Since: Unreleased.
    List<TrackingEvent> new_aims(const uint8_t (&device)[6]) const {
        uintptr_t len = 0;
        const TrackingEvent* first = session_new_aims(ptr.get(), device, &len);
        return {first, len};
    }

    /// Since: Unreleased.
    uint64_t dropped_aims() const { return session_dropped_aims(ptr.get()); }

    /// Since: Unreleased.
    bool next_event(SessionEvent& out) { return session_next_event(ptr.get(), &out); }

    /// Since: Unreleased.
    void zero(const uint8_t (&device)[6], float x, float y) { session_zero(ptr.get(), device, x, y); }

    /// Since: Unreleased.
    void reset_zero(const uint8_t (&device)[6]) { session_reset_zero(ptr.get(), device); }

    /// Since: Unreleased.
    void save_zero(const uint8_t (&device)[6]) { session_save_zero(ptr.get(), device); }

private:
    std::unique_ptr<ohc::Session, decltype(&session_free)> ptr;
};

} // namespace extras
} // namespace ohc

#endif // OHC_EXTRAS_HPP
