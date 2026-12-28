// What a game does with the SDK: one update per frame, then it reads where every tracker aims and
// takes the shots. It connects by itself, also when Odyssey Desktop starts later or restarts.
using Ohc = OdysseyArm.HubClient;

using var session = new Ohc.uniffi.Session();
var running = true;
Console.CancelKeyPress += (_, key) => { key.Cancel = true; running = false; };

var desktop = session.Desktop();
PrintDesktop(desktop);
while (running)
{
    session.Update();
    if (session.Desktop() != desktop)
    {
        desktop = session.Desktop();
        PrintDesktop(desktop);
    }
    PlayFrame(session);
    Thread.Sleep(16);
}

static void PrintDesktop(Ohc.uniffi.Desktop desktop) => Console.WriteLine(desktop switch
{
    Ohc.uniffi.Desktop.NotRunning => "Start Odyssey Desktop",
    Ohc.uniffi.Desktop.TooOld => "Update Odyssey Desktop",
    _ => "Connected to Odyssey Desktop",
});

static void PlayFrame(Ohc.uniffi.Session session)
{
    foreach (var device in session.Devices())
    {
        if (session.Aim(device.Uuid) is { } aim)
        {
            Console.WriteLine($"{device.Name} aims at ({aim.Aimpoint.X:F3}, {aim.Aimpoint.Y:F3}) on screen {aim.ScreenId}");
        }
    }

    while (session.NextEvent() is { } sessionEvent)
    {
        if (sessionEvent is not Ohc.uniffi.SessionEvent.Shot shot)
        {
            continue;
        }
        Console.WriteLine(shot.Aim is { } aim
            ? $"Shot at ({aim.Aimpoint.X:F3}, {aim.Aimpoint.Y:F3})"
            : "Shot past every screen");
    }
}
