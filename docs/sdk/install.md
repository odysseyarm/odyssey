<!-- order: 1 -->
<!-- description: Add the Odyssey client SDK to a C#, Python, C, C++, or Rust project. -->

# Installation

Before you add the SDK, install
[Odyssey Desktop](https://odysseyarm.com/downloads/) on the computer your app
runs on. Your app gets its data from Odyssey Desktop. Then add the SDK for your
language:

<!-- tabs: lang -->

**C#**

Install the [`OdysseyArm.HubClient`](https://www.nuget.org/packages/OdysseyArm.HubClient)
package from NuGet:

```sh
dotnet add package OdysseyArm.HubClient
```

This library supports .NET Standard 2.0 and 2.1 and .NET 8, so it also works in
Unity and in the .NET version of Godot.

**Python**

Install [`odysseyhubclient`](https://pypi.org/project/odysseyhubclient/) from
PyPI:

```sh
pip install odysseyhubclient
```

This library supports Python 3.8 and later. Import the module as `ohc_uniffi`.

**C**

If you use vcpkg, add `https://github.com/odysseyarm/vcpkg-registry` to your
project's `vcpkg-configuration.json` as a registry for the `odyssey-hub-client`
port, and add `odyssey-hub-client` to your `vcpkg.json`. Then add the following
to your CMake project:

```cmake
find_package(odyssey_hub_client CONFIG REQUIRED)
target_link_libraries(your_app PRIVATE ohc)
```

Otherwise, download `odyssey-hub-client.zip` from the latest
[`odyssey-hub-client-ffi` release](https://github.com/odysseyarm/odyssey/releases?q=odyssey-hub-client-ffi)
and extract it into your project. Then add its folder instead:

```cmake
add_subdirectory(odyssey-hub-client)
target_link_libraries(your_app PRIVATE ohc)
```

This links the static library. To link the shared one, set `BUILD_SHARED_LIBS`
to `ON` before `add_subdirectory`.

To use the zip with `find_package`, as the samples do, install it first with
`cmake -S odyssey-hub-client -B build` and
`cmake --install build --prefix <folder>`, and set `CMAKE_PREFIX_PATH` to that
folder.

Then include `ohc.h` in your code.

**C++**

If you use vcpkg, add `https://github.com/odysseyarm/vcpkg-registry` to your
project's `vcpkg-configuration.json` as a registry for the `odyssey-hub-client`
port, and add `odyssey-hub-client` to your `vcpkg.json`. Then add the following
to your CMake project:

```cmake
find_package(odyssey_hub_client CONFIG REQUIRED)
target_link_libraries(your_app PRIVATE ohc)
```

Otherwise, download `odyssey-hub-client.zip` from the latest
[`odyssey-hub-client-ffi` release](https://github.com/odysseyarm/odyssey/releases?q=odyssey-hub-client-ffi)
and extract it into your project. Then add its folder instead:

```cmake
add_subdirectory(odyssey-hub-client)
target_link_libraries(your_app PRIVATE ohc)
```

This links the static library. To link the shared one, set `BUILD_SHARED_LIBS`
to `ON` before `add_subdirectory`.

To use the zip with `find_package`, as the samples do, install it first with
`cmake -S odyssey-hub-client -B build` and
`cmake --install build --prefix <folder>`, and set `CMAKE_PREFIX_PATH` to that
folder.

Then include `ohc.hpp` in your code. For the `Session` and `TrackingHistory`
classes, also include `ohc_extras.hpp`.

**Rust**

The crates are not on crates.io. Add them to `Cargo.toml` as git
dependencies:

```toml
[dependencies]
odyssey-hub-client = { git = "https://github.com/odysseyarm/odyssey" }
odyssey-hub-common = { git = "https://github.com/odysseyarm/odyssey" }
# Only for zeroing: the Vector2 and Vector3 that zero() takes.
odyssey-hub-server-interface = { git = "https://github.com/odysseyarm/odyssey" }
```

To build them, make sure the Protocol Buffers compiler, `protoc`, is on your
`PATH`.

<!-- /tabs -->

> [!WARNING]
> In Unity, dispose the client or the session in `OnDestroy`. If a call is still running when
> Unity reloads its scripts, it calls back into unloaded code and crashes the
> Editor.

## Next step

Follow the [Quickstart](./quickstart.md) to connect and print tracking data.
