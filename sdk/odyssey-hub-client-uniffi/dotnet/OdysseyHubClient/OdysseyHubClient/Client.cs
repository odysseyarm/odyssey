using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading.Tasks;
using System.Threading.Channels;

using Ohc = OdysseyArm.HubClient;

namespace OdysseyArm.HubClient
{
    /// <summary>Hub client.</summary>
    /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
    public class Client : IDisposable
    {
        private uniffi.Client _inner;

        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Client()
        {
            unsafe
            {
                _inner = new uniffi.Client();
            }
        }

        [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
        unsafe delegate void EventDelegate(uniffi.Event? @event, uniffi.ClientException? @error);

        /// <summary>
        /// Connects to the hub. Every other call fails with NotConnected until this completes.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task Connect()
        {
            return _inner.Connect();
        }

        /// <summary>
        /// The devices currently connected to the hub.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task<uniffi.Device[]> GetDeviceList()
        {
            return _inner.GetDeviceList();
        }

        /// <summary>
        /// A snapshot of the accessory map.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task<uniffi.AccessoryMapEntry[]> GetAccessoryMap()
        {
            return _inner.GetAccessoryMap();
        }

        /// <summary>
        /// Streams events from every device on the hub into <paramref name="channelWriter"/>.
        /// An error ends the stream: it is written to the channel, then the channel is completed.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task SubscribeEvents(ChannelWriter<(uniffi.Event?, uniffi.ClientException?)> channelWriter)
        {
            return Task.Run(async () =>
            {
                try
                {
                    using var stream = await _inner.SubscribeEvents();
                    while (true)
                    {
                        var @event = await stream.Next();
                        await channelWriter.WriteAsync((@event, null));
                    }
                }
                catch (uniffi.ClientException error)
                {
                    await channelWriter.WriteAsync((null, error));
                }
                finally
                {
                    channelWriter.TryComplete();
                }
            });
        }

        /// <summary>
        /// Writes the full device list to <paramref name="channelWriter"/> whenever a device
        /// connects or disconnects. An error is written, then the channel is completed.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task SubscribeDeviceList(ChannelWriter<(uniffi.Device[]?, uniffi.ClientException?)> channelWriter)
        {
            return Task.Run(async () =>
            {
                try
                {
                    using var stream = await _inner.SubscribeDeviceList();
                    while (true)
                    {
                        var deviceList = await stream.Next();
                        await channelWriter.WriteAsync((deviceList, null));
                    }
                }
                catch (uniffi.ClientException error)
                {
                    await channelWriter.WriteAsync((null, error));
                }
                finally
                {
                    channelWriter.TryComplete();
                }
            });
        }

        /// <summary>
        /// Writes each accessory map snapshot to <paramref name="channelWriter"/>. An error is
        /// written, then the channel is completed.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task SubscribeAccessoryMap(ChannelWriter<(uniffi.AccessoryMapEntry[]?, uniffi.ClientException?)> channelWriter)
        {
            return Task.Run(async () =>
            {
                try
                {
                    using var stream = await _inner.SubscribeAccessoryMap();
                    while (true)
                    {
                        var snapshot = await stream.Next();
                        await channelWriter.WriteAsync((snapshot, null));
                    }
                }
                catch (uniffi.ClientException error)
                {
                    await channelWriter.WriteAsync((null, error));
                }
                finally
                {
                    channelWriter.TryComplete();
                }
            });
        }

        /// <summary>
        /// Writes the list of calibrated screens to <paramref name="channelWriter"/>, once at the
        /// start and again after every calibration. A calibration can leave the corners as they
        /// were. An error is written, then the channel is completed. It needs the same Odyssey
        /// Desktop as <see cref="GetScreenList"/>.
        /// </summary>
        /// <since>UniFFI SDK 0.5.0.</since>
        public Task SubscribeScreenList(ChannelWriter<(uniffi.ScreenInfo[]?, uniffi.ClientException?)> channelWriter)
        {
            return Task.Run(async () =>
            {
                try
                {
                    using var stream = await _inner.SubscribeScreenList();
                    while (true)
                    {
                        var screens = await stream.Next();
                        await channelWriter.WriteAsync((screens, null));
                    }
                }
                catch (uniffi.ClientException error)
                {
                    await channelWriter.WriteAsync((null, error));
                }
                finally
                {
                    channelWriter.TryComplete();
                }
            });
        }

        /// <summary>Streams shot-lookback updates from device.</summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task SubscribeShotLookback(uniffi.Device device, ChannelWriter<(ushort?, uniffi.ClientException?)> channelWriter)
        {
            return Task.Run(async () =>
            {
                try
                {
                    using var stream = await _inner.SubscribeShotLookback(device);
                    while (true)
                    {
                        var lookback = await stream.Next();
                        await channelWriter.WriteAsync((lookback, null));
                    }
                }
                catch (uniffi.ClientException error)
                {
                    await channelWriter.WriteAsync((null, error));
                }
                finally
                {
                    channelWriter.TryComplete();
                }
            });
        }

        /// <summary>
        /// Sends a vendor packet with the given tag to the device.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task WriteVendor(uniffi.Device device, byte tag, byte[] data)
        {
            return _inner.WriteVendor(device, tag, data);
        }

        /// <summary>
        /// Goes back to the device's saved zero, or removes its zero if none is saved, and returns
        /// how it ended.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task<uniffi.ZeroOutcome> ResetZero(uniffi.Device device)
        {
            return _inner.ResetZero(device);
        }

        /// <summary>
        /// Zeroes against target and returns how it ended. translation is where the sight line
        /// starts relative to the tracker, in meters; null keeps the device's sight offset.
        /// trackingEvent is the aim to use; null means the device's current tracking. Odyssey
        /// Desktop 0.7.5 and older can't keep the sight offset. With them, a null translation
        /// throws ClientException.RpcFailure with the reason DesktopTooOld.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task<uniffi.ZeroOutcome> Zero(uniffi.Device device, uniffi.Vector3f32? translation, uniffi.Vector2f32 target, uniffi.TrackingEvent? trackingEvent = null)
        {
            return _inner.Zero(device, translation, target, trackingEvent);
        }

        /// <summary>
        /// Saves the device's zero so that it survives restarts, and returns how it ended.
        /// </summary>
        /// <since>UniFFI SDK 0.4.2.</since>
        public Task<uniffi.ZeroOutcome> SaveZero(uniffi.Device device)
        {
            return _inner.SaveZero(device);
        }

        /// <summary>Resets device shot lookback.</summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task<ushort> ResetShotLookback(uniffi.Device device)
        {
            return _inner.ResetShotLookback(device);
        }

        /// <summary>Gets device shot lookback.</summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task<ushort> GetShotLookback(uniffi.Device device)
        {
            return _inner.GetShotLookback(device);
        }

        /// <summary>Sets device shot lookback in milliseconds.</summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task SetShotLookback(uniffi.Device device, ushort lookback_ms)
        {
            return _inner.SetShotLookback(device, lookback_ms);
        }

        /// <summary>Saves device shot lookback.</summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task SaveShotLookback(uniffi.Device device)
        {
            return _inner.SaveShotLookback(device);
        }

        /// <summary>Gets screen information by ID.</summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        public Task<uniffi.ScreenInfo> GetScreenInfoById(byte screenId)
        {
            return _inner.GetScreenInfoById(screenId);
        }

        /// <summary>
        /// Every calibrated screen, by ID, with its corners in meters. Odyssey Desktop 0.7.5 and
        /// earlier don't have this call, so it throws ClientException.RpcFailure with status code
        /// 12 (UNIMPLEMENTED).
        /// </summary>
        /// <since>UniFFI SDK 0.5.0.</since>
        public Task<uniffi.ScreenInfo[]> GetScreenList()
        {
            return _inner.GetScreenList();
        }

        /// <summary>
        /// Has the accessory with this key in the accessory map belong to a device or a screen, or
        /// to nothing if assignment is null.
        /// </summary>
        /// <since>UniFFI SDK 0.5.0.</since>
        public Task AssignAccessory(ulong key, uniffi.AccessoryAssignment? assignment)
        {
            return _inner.AssignAccessory(key, assignment);
        }

        /// <summary>
        /// Forgets the accessory with this key in the accessory map. To use it again, the user has
        /// to add it again.
        /// </summary>
        /// <since>UniFFI SDK 0.5.0.</since>
        public Task ForgetAccessory(ulong key)
        {
            return _inner.ForgetAccessory(key);
        }

        /// <summary>
        /// Replaces the saved settings of every accessory. A change that another app or the user
        /// made since you read the map is lost, and accessories that aren't in entries are
        /// forgotten.
        /// </summary>
        /// <since>UniFFI SDK 0.2.1 (earliest tagged release).</since>
        [Obsolete("Call AssignAccessory or ForgetAccessory, which change one accessory.")]
        public Task UpdateAccessoryInfoMap(uniffi.AccessoryInfoMapEntry[] entries)
        {
            return _inner.UpdateAccessoryInfoMap(entries);
        }

        /// <summary>
        /// Ends every subscription task and fails every pending call with NotConnected.
        /// Call it (e.g. from Unity <c>OnDestroy</c>) before the scripting domain unloads.
        /// A native call still pending afterwards calls back into unloaded code.
        /// </summary>
        /// <since>UniFFI SDK 0.3.0.</since>
        public void Dispose()
        {
            // Disposing _inner too would make every later call, such as a second Dispose, throw
            // ObjectDisposedException. Its finalizer frees the native client.
            _inner.Close();
        }
    }
}
