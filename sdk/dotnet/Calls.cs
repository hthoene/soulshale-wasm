// Functions plugins offer each other, whatever they are built on. The guide for authors, with what
// is open and what is restricted:
// https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md

#nullable enable

using System;
using System.Collections.Generic;
using System.Text;

namespace Soulshale
{
    /// <summary>A call of a function this plugin offers.</summary>
    /// <param name="Request">What it asks.</param>
    /// <param name="Caller">The id of the plugin that calls. The server says it.</param>
    /// <param name="CallerKind">What kind of plugin that is (<c>Abi.PluginKind</c>).</param>
    public sealed record FunctionCall(Data Request, string Caller, uint CallerKind);

    /// <summary>The answer a function still owes. Without one within 30 seconds the caller gets
    /// <c>Abi.InteropStatus.Unclear</c>.</summary>
    public sealed class Answer
    {
        private readonly ulong call;

        internal bool Done;

        internal Answer(ulong call) => this.call = call;

        /// <summary>Answers the call.</summary>
        public void Send(Data data) => End(() => data);

        /// <summary>Answers with an error; the caller gets its text.</summary>
        public void Fail(Exception e) => End(() => throw e);

        private void End(Func<Data> answer)
        {
            if (Done)
            {
                throw new SoulshaleException(Abi.Status.NotFound, "the call is answered already");
            }
            Done = true;
            var (code, bytes) = ApiOffer.Result(answer);
            Plugin.Call(() => InteropApi.Answer(call, code, bytes));
        }
    }

    /// <summary>Offers functions to other plugins, in <c>Load</c>. Each one is open or restricted:
    /// <code>new ApiOffer("shop", 1, 0)
    ///     .Open("price", Price)
    ///     .Restricted("give_money", GiveMoney)
    ///     .Register();</code></summary>
    public sealed class ApiOffer
    {
        private readonly string name;
        private readonly uint major, minor;
        private readonly List<InteropApi.FunctionSpec> specs = new();
        private readonly List<(Func<FunctionCall, Data>? Now, Action<FunctionCall, Answer>? Later)> functions = new();

        /// <summary>The name is the plugin's id, or its id, <c>:</c> and a name of its own. Raise
        /// <paramref name="minor"/> when you add something, <paramref name="major"/> when old callers
        /// would break.</summary>
        public ApiOffer(string name, uint major, uint minor) =>
            (this.name, this.major, this.minor) = (name, major, minor);

        /// <summary>A function every plugin may call. Only for what gives the caller no power: asking
        /// for a price.</summary>
        public ApiOffer Open(string function, Func<FunctionCall, Data> run) =>
            Add(Abi.FunctionAccess.Open, function, run, null);

        /// <summary>A function a WebAssembly plugin may call only after the server's owner allowed it:
        /// for everything else, such as giving money.</summary>
        public ApiOffer Restricted(string function, Func<FunctionCall, Data> run) =>
            Add(Abi.FunctionAccess.Restricted, function, run, null);

        /// <summary><see cref="Open"/> for a function that answers later. An exception it throws is its
        /// answer.</summary>
        public ApiOffer OpenLater(string function, Action<FunctionCall, Answer> run) =>
            Add(Abi.FunctionAccess.Open, function, null, run);

        /// <summary><see cref="Restricted"/> for a function that answers later. An exception it throws
        /// is its answer.</summary>
        public ApiOffer RestrictedLater(string function, Action<FunctionCall, Answer> run) =>
            Add(Abi.FunctionAccess.Restricted, function, null, run);

        private ApiOffer Add(uint access, string function, Func<FunctionCall, Data>? now,
            Action<FunctionCall, Answer>? later)
        {
            specs.Add(new InteropApi.FunctionSpec(access, 0, function));
            functions.Add((now, later));
            return this;
        }

        /// <summary>Offers the functions; answers the handle for <c>InteropApi.Withdraw</c>.</summary>
        public ulong Register()
        {
            var run = Callbacks.Register(new Action<InteropApi.FunctionCall, uint>((call, sink) =>
            {
                var (code, bytes) = Run(call);
                if (bytes.Length > 0)
                {
                    CoreHost.ByteSinkWrite(sink, bytes);
                }
                if (code != Abi.Status.Ok)
                {
                    throw new PluginWorld.WitException<int>(code, 0);
                }
            }));
            return Plugin.Call(() => InteropApi.Offer(
                new InteropApi.ApiSpec(0, name, major, minor, Abi.Owner.Global, specs, run, 0, 0)));
        }

        private (int, byte[]) Run(InteropApi.FunctionCall record)
        {
            if (record.function >= (uint)functions.Count)
            {
                return (Abi.Status.NotFound, Encoding.UTF8.GetBytes("there is no such function"));
            }
            FunctionCall call;
            try
            {
                call = new FunctionCall(Data.Decode(record.data), record.caller, record.callerKind);
            }
            catch (SoulshaleException e)
            {
                return (e.Code, Encoding.UTF8.GetBytes(e.Message));
            }
            var (now, later) = functions[(int)record.function];
            if (now != null)
            {
                return Result(() => now(call));
            }
            if ((record.flags & Abi.CallFlag.Later) == 0)
            {
                return (Abi.InteropStatus.Busy,
                    Encoding.UTF8.GetBytes("this function answers later: call it with CallLater"));
            }
            var answer = new Answer(record.call);
            try
            {
                later!(call, answer);
            }
            catch (Exception e) when (!answer.Done)
            {
                answer.Done = true;
                return Result(() => throw e);
            }
            catch (Exception e)
            {
                Plugin.Log(Abi.LogLevel.Error, $"a function failed after its answer: {e.Message}");
            }
            return (Abi.InteropStatus.Pending, Array.Empty<byte>());
        }

        /// <summary>The result of a function that ran. An error of it never tells the caller that
        /// nothing happened: the codes that say so may come from anything the function did after
        /// something else.</summary>
        internal static (int, byte[]) Result(Func<Data> answer)
        {
            try
            {
                return (Abi.Status.Ok, answer().Encode());
            }
            catch (Exception e)
            {
                var unclear = e is SoulshaleException s && s.Code == Abi.InteropStatus.Unclear;
                return (unclear ? Abi.InteropStatus.Unclear : Abi.Status.Error, Encoding.UTF8.GetBytes(e.Message));
            }
        }
    }

    /// <summary>The functions another plugin offers, to call them from <c>Enable</c> on. They are found
    /// at their first call, and again when the other plugin was reloaded.
    /// <para>The code of a <see cref="SoulshaleException"/> says whether the function ran. It did not
    /// with <c>InteropStatus.Busy</c> (try again later), <c>Status.Denied</c> (the console names the
    /// command that allows it), <c>NotFound</c>, <c>Disabled</c>, <c>Limit</c>, <c>InvalidArgument</c>
    /// and <c>WrongPhase</c>. After <c>InteropStatus.Unclear</c> it MAY have run: never call
    /// again.</para></summary>
    public sealed class PluginApi
    {
        private static readonly Dictionary<ulong, Action<Data?, SoulshaleException?>> Replies = new();
        private static uint replyRun;

        private readonly string name;
        private readonly uint major, minor;
        private readonly Dictionary<string, ulong> found = new();

        /// <summary>The functions offered as <paramref name="name"/>, in this major version and at least
        /// this minor one.</summary>
        public PluginApi(string name, uint major, uint minor) =>
            (this.name, this.major, this.minor) = (name, major, minor);

        private ulong Find(string function) =>
            found[function] = Plugin.Call(() => InteropApi.Find(name, major, minor, function));

        /// <summary>Whether the other plugin is there and has the function.</summary>
        public bool Has(string function)
        {
            try
            {
                Find(function);
                return true;
            }
            catch (SoulshaleException)
            {
                return false;
            }
        }

        /// <summary>Runs a call with the number of a function. The number of an API that went away
        /// answers <c>NotFound</c>: then the function has another one. With the same number the answer
        /// came from the function itself, which must not run twice.</summary>
        private T With<T>(string function, Data request, Func<InteropApi.CallRequest, T> call)
        {
            var bytes = request.Encode();
            T Try(ulong number) => Plugin.Call(() => call(new InteropApi.CallRequest(0, number, bytes)));
            if (!found.TryGetValue(function, out var number))
            {
                return Try(Find(function));
            }
            ulong again;
            try
            {
                return Try(number);
            }
            catch (SoulshaleException e) when (e.Code == Abi.Status.NotFound)
            {
                again = Find(function);
                if (again == number)
                {
                    throw;
                }
            }
            return Try(again);
        }

        private static Data ReadAnswer(byte[] bytes)
        {
            try
            {
                return Data.Decode(bytes);
            }
            catch (SoulshaleException e)
            {
                throw new SoulshaleException(Abi.InteropStatus.Unclear,
                    "the function ran, but its answer is lost: " + e.Message);
            }
        }

        /// <summary>Calls a function now and answers what it answers.</summary>
        public Data Call(string function, Data request) =>
            ReadAnswer(With(function, request, r => InteropApi.Call(true, r)));

        /// <summary>Calls a function as a task of its plugin; <paramref name="reply"/> gets the answer or
        /// the failure on <paramref name="owner"/>, exactly once, after 30 seconds at the latest. Nobody
        /// waits. When this throws, <paramref name="reply"/> does not run.</summary>
        public void CallLater(CoreTypes.Owner owner, string function, Data request,
            Action<Data?, SoulshaleException?> reply)
        {
            if (replyRun == 0)
            {
                replyRun = Callbacks.Register(new Action<InteropApi.CallReply>(Reply));
            }
            var call = With(function, request,
                r => InteropApi.CallLater(r, new InteropApi.ReplySpec(owner, replyRun, 0, 0)));
            Replies[call] = reply;
        }

        private static void Reply(InteropApi.CallReply record)
        {
            if (!Replies.Remove(record.call, out var reply))
            {
                return;
            }
            Data? data = null;
            SoulshaleException? failure = null;
            try
            {
                data = record.status == Abi.Status.Ok
                    ? ReadAnswer(record.data)
                    : throw new SoulshaleException(record.status, record.error);
            }
            catch (SoulshaleException e)
            {
                failure = e;
            }
            try
            {
                reply(data, failure);
            }
            catch (Exception e)
            {
                throw new PluginWorld.WitException<int>(Callbacks.Fail(e), 0);
            }
        }
    }
}
