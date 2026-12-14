C# wrapper library for the native Odyssey client library.

Every native operation reports errors as `ClientException`:

- `NotConnected` means no connection has been established.
- `RpcFailure` exposes the original gRPC status code and message through its
  source object.
- `ConnectionFailure` holds a typed error from the local transport or socket.
- `InvalidArgument` means a device record or accessory identity is malformed.
  A bad record gives you an error you can catch, with no panic and no
  truncation.

After you update the native library, regenerate the bindings.

Device records expose `DfuMode` and `DeviceGate` as public enums. The C# binding
generator sets their visibility along with the transport enums.

To build all target frameworks, run `dotnet build` with the .NET 10 SDK. The
runtime targets are still .NET Standard 2.0/2.1 and .NET 8. The .NET 8 SDK
can't build the .NET Standard targets because its compiler rejects the embedded
attributes that PolySharp 1.16 generates for them.

Subscription helpers write any setup or streaming error as the last item in the
channel. On exit, they complete the channel and dispose the native stream. Read
from the channel until it completes. If you stop early, you miss the final
error.

Dispose the client before the scripting domain reloads or the process shuts
down, for example in Unity's `OnDestroy`. Disposing the client ends every
subscription with `StreamEnd`, and pending and later calls fail with
`NotConnected`. If you don't dispose it, a native call still pending during a
domain reload calls back into unloaded code and crashes the Editor.
