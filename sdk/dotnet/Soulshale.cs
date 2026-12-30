// The C# SDK of Soulshale's WebAssembly plugins: the plugin's lifecycle, the callback table,
// events and commands. The plugin API itself is the bindings componentize-dotnet generates from
// the WIT, named by the aliases in Generated.cs (PlayersApi, EventsApi, CoreTypes, …).

#nullable enable

using System;
using System.Buffers.Binary;
using System.Collections.Generic;
using System.Text;

namespace Soulshale
{
    /// <summary>A plugin: derive from it, override what it does in the steps of its lifecycle
    /// and register one instance from a module initializer:
    /// <code>[ModuleInitializer] internal static void Init() => Plugin.Register(new MyPlugin());</code>
    /// </summary>
    public abstract partial class Plugin
    {
        internal static Plugin? Current;

        /// <summary>Makes <paramref name="plugin"/> the plugin of this component.</summary>
        public static void Register(Plugin plugin) => Current = plugin;

        /// <summary>Subscribes, adds commands and reads the configuration. <paramref name="owner"/>
        /// is the owner this instance serves (one instance per world with
        /// <c>threading = "per-owner"</c>).</summary>
        public virtual void Load(CoreTypes.Owner owner) { }

        /// <summary>Runs after the worlds exist.</summary>
        public virtual void Enable() { }

        /// <summary>Runs at shutdown or before a reload.</summary>
        public virtual void Disable() { }

        /// <summary>Whether the plugin keeps state over a reload (<see cref="SaveState"/>,
        /// <see cref="RestoreState"/>).</summary>
        public virtual bool KeepsState => false;

        /// <summary>The state to keep over a reload.</summary>
        public virtual byte[] SaveState() => Array.Empty<byte>();

        /// <summary>Takes over the state of the build before.</summary>
        public virtual void RestoreState(byte[] state) { }

        /// <summary>Writes a line to the server's log (<c>Abi.LogLevel.Info</c>, …).</summary>
        public static void Log(uint level, string message) => CoreHost.Log(level, message);

        /// <summary>Whether the owner of the server granted the plugin a capability, such as
        /// <c>commands.watch</c>: one of <c>optional-permissions</c> in its manifest may be missing.
        /// Needs no capability itself. A layer up to 0.1.5 does not load a plugin that calls
        /// this.</summary>
        public static bool Granted(string capability) => CoreHost.Granted(capability);

        /// <summary>A text without formatting.</summary>
        public static CoreTypes.Text Plain(string text) => new(text, Abi.TextFormat.Plain);

        /// <summary>Sends a chat message to a player.</summary>
        public static void SendMessage(CoreTypes.Uuid player, CoreTypes.Text text) =>
            Call(() => PlayersApi.SendMessage(player, text));

        /// <summary>Adds the command <c>/name</c> without arguments: <paramref name="run"/>
        /// answers its result value. Trees with arguments go through <c>CommandsApi.Add</c> with
        /// a callback of <see cref="Callbacks.Register"/>.</summary>
        public static void Command(string name, Func<Invocation, int> run, string permission = "", uint level = 0)
        {
            var execute = Callbacks.Register(new Func<CommandsApi.CommandInvocation, int, int>((invocation, _) =>
            {
                try
                {
                    return run(new Invocation(invocation));
                }
                catch (Exception e)
                {
                    throw new PluginWorld.WitException<int>(Callbacks.Fail(e), 0);
                }
            }));
            var node = new CommandsApi.CommandNode(
                Abi.NodeIndex.Root, Abi.Node.Literal, name, 0, false, 0, false, 0, level, permission, 1, 0);
            Call(() => CommandsApi.Add(new CommandsApi.CommandSpec(
                new List<CommandsApi.CommandNode> { node }, execute, 0, 0, 0, new List<string>())));
        }

        /// <summary>Runs a call of the bindings; a failed one throws a <see cref="SoulshaleException"/>.</summary>
        public static void Call(Action call)
        {
            try
            {
                call();
            }
            catch (PluginWorld.WitException<CoreTypes.Error> e)
            {
                throw new SoulshaleException(e.TypedValue.code, e.TypedValue.message);
            }
        }

        /// <summary>Runs a call of the bindings and answers its value; a failed one throws a
        /// <see cref="SoulshaleException"/>.</summary>
        public static T Call<T>(Func<T> call)
        {
            try
            {
                return call();
            }
            catch (PluginWorld.WitException<CoreTypes.Error> e)
            {
                throw new SoulshaleException(e.TypedValue.code, e.TypedValue.message);
            }
        }
    }

    /// <summary>A failed call of the plugin API, or the failure a plugin answers: a status code
    /// (<c>Abi.Status</c>) and the reason.</summary>
    public sealed class SoulshaleException : Exception
    {
        /// <summary>The status code.</summary>
        public int Code { get; }

        /// <summary>A failure with a status code.</summary>
        public SoulshaleException(int code, string message) : base(message) => Code = code;
    }

    /// <summary>A run of a command.</summary>
    public sealed class Invocation
    {
        /// <summary>The invocation as the layer passes it.</summary>
        public CommandsApi.CommandInvocation Raw { get; }

        internal Invocation(CommandsApi.CommandInvocation raw) => Raw = raw;

        /// <summary>The player who runs the command; none for another sender.</summary>
        public CoreTypes.Uuid? Player =>
            Raw.sender.kind == Abi.Sender.Player ? Raw.sender.entity : null;

        /// <summary>Whether the line was typed at the server console: false for everything else that
        /// runs as the console, such as RCON, scheduled tasks, functions and other plugins, and on a
        /// server that does not tell. Only while the command runs.</summary>
        public bool TypedAtConsole
        {
            get
            {
                try
                {
                    return Plugin.Call(() => GuestLaterFields.CommandFnInvocationSenderTyped()) == Abi.Typed.Yes;
                }
                catch (SoulshaleException)
                {
                    return false;
                }
            }
        }

        /// <summary>Sends a text to who runs the command: a player gets a chat message, the
        /// console a log line, with translated texts in English.</summary>
        public void Reply(CoreTypes.Text text)
        {
            if (Player is { } player)
            {
                Plugin.SendMessage(player, text);
            }
            else
            {
                Plugin.Log(Abi.LogLevel.Info, Shown(text));
            }
        }

        private static string Shown(CoreTypes.Text text)
        {
            if (text.format != Abi.TextFormat.Json)
            {
                return text.text;
            }
            try
            {
                return Plugin.Call(() => TranslationsApi.Plain(text));
            }
            catch (SoulshaleException)
            {
                return text.text;
            }
        }
    }

    /// <summary>The functions the layer calls back, by the index it passes back.</summary>
    public static class Callbacks
    {
        private static readonly List<Delegate?> Table = new() { null };

        internal static string Failed = "";

        /// <summary>Adds a delegate to the table and answers its index for a spec of the plugin
        /// API (never 0, which means none). Its type is the export's (see
        /// <c>CallbacksExportsImpl</c>) without the callback and user parameters.</summary>
        public static uint Register(Delegate f)
        {
            Table.Add(f);
            return (uint)(Table.Count - 1);
        }

        internal static Delegate Get(uint callback) =>
            callback < Table.Count && Table[(int)callback] is { } f
                ? f
                : throw new InvalidOperationException("the layer called a callback the plugin did not register");

        /// <summary>The status of a failure; its reason goes to <c>last-error</c>.</summary>
        internal static int Fail(Exception e)
        {
            Failed = e.Message;
            return e is SoulshaleException s ? s.Code : Abi.Status.Error;
        }
    }

    /// <summary>A handler of an event: it may change the record (cancel it, set its plain
    /// fields), which the layer then writes back.</summary>
    public delegate void Handler<T>(ref T e);

    /// <summary>Subscriptions to events: <c>Events.OnPlayerJoin(…)</c> and one function per
    /// event kind.</summary>
    public static partial class Events
    {
        /// <summary>Subscribes a callback (see <see cref="Callbacks.Register"/>) to an event kind;
        /// answers the handler's id.</summary>
        public static ulong Subscribe(uint kind, Delegate run, int priority = 0, uint flags = 0) =>
            Plugin.Call(() => EventsApi.Subscribe(
                new EventsApi.SubscribeSpec(kind, priority, flags, Callbacks.Register(run), 0, 0)));

        /// <summary>The callback of an event whose record arrives packed.</summary>
        internal static Func<byte[], int> Packed<T>(Func<Packing.Reader, T> unpack, Func<T, T, bool> changed,
            Action<T> publish, Handler<T> handler) => block =>
        {
            var r = new Packing.Reader(block);
            var e = unpack(r);
            if (r.Bad)
            {
                Callbacks.Failed = "a packed event record shorter than its fields";
                return Abi.Status.InvalidArgument;
            }
            var status = Run(handler, ref e);
            // The block is unchanged: unpacking it again gives the record as it came. What the
            // handler changed counts also when it failed after that.
            if (changed(unpack(new Packing.Reader(block)), e))
            {
                publish(e);
            }
            return status;
        };

        /// <summary>The callback of an event whose record is plain data.</summary>
        internal static Func<T, int> Plain<T>(Func<T, T, bool> changed, Action<T> publish, Handler<T> handler) => e =>
        {
            var before = e;
            var status = Run(handler, ref e);
            if (changed(before, e))
            {
                publish(e);
            }
            return status;
        };

        private static int Run<T>(Handler<T> handler, ref T e)
        {
            try
            {
                handler(ref e);
            }
            catch (Exception x)
            {
                return Callbacks.Fail(x);
            }
            return Abi.Status.Ok;
        }
    }

    internal static partial class Packing
    {
        /// <summary>Reads a packed event record: its fields in order, little-endian; strings and
        /// bytes as a u32 length and the bytes, lists as a u32 count and the elements. Past the
        /// end it answers zero values and marks the record bad.</summary>
        internal sealed class Reader
        {
            private readonly byte[] block;
            private int at;

            internal bool Bad { get; private set; }

            internal Reader(byte[] block) => this.block = block;

            private ReadOnlySpan<byte> Take(int n)
            {
                if (n < 0 || block.Length - at < n)
                {
                    Bad = true;
                    at = block.Length;
                    return new byte[Math.Max(n, 0)];
                }
                var s = new ReadOnlySpan<byte>(block, at, n);
                at += n;
                return s;
            }

            internal byte Byte() => Take(1)[0];
            internal sbyte Sbyte() => (sbyte)Byte();
            internal ushort Ushort() => BinaryPrimitives.ReadUInt16LittleEndian(Take(2));
            internal short Short() => BinaryPrimitives.ReadInt16LittleEndian(Take(2));
            internal uint Uint() => BinaryPrimitives.ReadUInt32LittleEndian(Take(4));
            internal int Int() => BinaryPrimitives.ReadInt32LittleEndian(Take(4));
            internal ulong Ulong() => BinaryPrimitives.ReadUInt64LittleEndian(Take(8));
            internal long Long() => BinaryPrimitives.ReadInt64LittleEndian(Take(8));
            internal float Float() => BinaryPrimitives.ReadSingleLittleEndian(Take(4));
            internal double Double() => BinaryPrimitives.ReadDoubleLittleEndian(Take(8));
            internal bool Bool() => Byte() != 0;
            internal string Str() => Encoding.UTF8.GetString(Take((int)Math.Min(Uint(), int.MaxValue)));
            internal byte[] Bytes() => Take((int)Math.Min(Uint(), int.MaxValue)).ToArray();

            /// <summary>The count of a list; never more than the bytes left, so a bad count
            /// cannot make a large allocation.</summary>
            internal int Count()
            {
                var n = Uint();
                if (n > (uint)(block.Length - at))
                {
                    Bad = true;
                    return 0;
                }
                return (int)n;
            }
        }

        internal static bool ChangedList<T>(IReadOnlyList<T>? a, IReadOnlyList<T>? b, Func<int, bool> differs)
        {
            var n = a?.Count ?? 0;
            if (n != (b?.Count ?? 0))
            {
                return true;
            }
            for (var i = 0; i < n; i++)
            {
                if (differs(i))
                {
                    return true;
                }
            }
            return false;
        }
    }
}

namespace PluginWorld.wit.Exports.soulshale.guest
{
    public partial class CallbacksExportsImpl
    {
        /// <summary><c>last-error</c></summary>
        public static string LastError()
        {
            var s = global::Soulshale.Callbacks.Failed;
            global::Soulshale.Callbacks.Failed = "";
            return s;
        }

        /// <summary><c>on-packed-inline</c>: the block from the words, to the packed callback.</summary>
        public static int OnPackedInline(ulong head, ulong user, uint len, ulong w0, ulong w1, ulong w2, ulong w3,
            ulong w4, ulong w5, ulong w6, ulong w7, ulong w8, ulong w9, ulong w10, ulong w11, ulong w12)
        {
            Span<ulong> words = stackalloc ulong[] { w0, w1, w2, w3, w4, w5, w6, w7, w8, w9, w10, w11, w12 };
            if (len > words.Length * 8)
            {
                global::Soulshale.Callbacks.Failed = "a packed event block longer than its words";
                return global::Soulshale.Abi.Status.InvalidArgument;
            }
            var block = new byte[len];
            Span<byte> all = stackalloc byte[words.Length * 8];
            for (var i = 0; i < words.Length; i++)
            {
                BinaryPrimitives.WriteUInt64LittleEndian(all.Slice(i * 8), words[i]);
            }
            all.Slice(0, (int)len).CopyTo(block);
            var callback = (uint)head;
            return ((Func<byte[], int>)global::Soulshale.Callbacks.Get(callback))(block);
        }
    }

    /// <summary>The lifecycle exports: the registered <see cref="global::Soulshale.Plugin"/>.</summary>
    public class LifecycleExportsImpl : ILifecycleExports
    {
        /// <summary>The all-zero player UUID in a callback means "no player" (see wit/guest.wit).</summary>
        private const uint NoPlayer = 1u << 31;

        /// <summary><c>info</c>: none without a registered plugin.</summary>
        public static ILifecycleExports.PluginInfo? Info() =>
            global::Soulshale.Plugin.Current is { } p
                ? new ILifecycleExports.PluginInfo(global::Soulshale.Plugin.AbiMinor, NoPlayer, "dotnet", 0, p.KeepsState,
                    p.KeepsState)
                : null;

        /// <summary><c>load</c></summary>
        public static void Load(CoreTypes.Owner owner) => Step(p => p.Load(owner));

        /// <summary><c>enable</c></summary>
        public static void Enable() => Step(p => p.Enable());

        /// <summary><c>disable</c></summary>
        public static void Disable() => Step(p => p.Disable());

        /// <summary><c>save-state</c></summary>
        public static byte[] SaveState()
        {
            byte[] state = Array.Empty<byte>();
            Step(p => state = p.SaveState());
            return state;
        }

        /// <summary><c>restore-state</c></summary>
        public static void RestoreState(byte[] state) => Step(p => p.RestoreState(state));

        private static void Step(Action<global::Soulshale.Plugin> step)
        {
            if (global::Soulshale.Plugin.Current is not { } p)
            {
                return;
            }
            try
            {
                step(p);
            }
            catch (Exception e)
            {
                var code = global::Soulshale.Callbacks.Fail(e);
                throw new global::PluginWorld.WitException<CoreTypes.Error>(new CoreTypes.Error(code, e.Message), 0);
            }
        }
    }
}
