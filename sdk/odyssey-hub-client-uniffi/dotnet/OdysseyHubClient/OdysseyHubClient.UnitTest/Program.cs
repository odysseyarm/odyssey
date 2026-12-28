// Checks what the package README promises about a disposed client. Needs no hub.
using System.Threading.Channels;
using Ohc = OdysseyArm.HubClient;

var client = new Ohc.Client();
client.Dispose();
client.Dispose();

await ExpectNotConnected("Connect", client.Connect);
await ExpectNotConnected("GetDeviceList", client.GetDeviceList);
await ExpectNotConnected("GetScreenList", client.GetScreenList);

var events = Channel.CreateUnbounded<(Ohc.uniffi.Event?, Ohc.uniffi.ClientException?)>();
await client.SubscribeEvents(events.Writer);
if (!events.Reader.TryRead(out var last) || last.Item2 is not Ohc.uniffi.ClientException.NotConnected)
    throw new Exception("SubscribeEvents ended without writing NotConnected to the channel");

Console.WriteLine("Passed");

static async Task ExpectNotConnected(string name, Func<Task> call)
{
    try
    {
        await call();
    }
    catch (Ohc.uniffi.ClientException.NotConnected)
    {
        return;
    }
    throw new Exception($"{name} succeeded after Dispose");
}
