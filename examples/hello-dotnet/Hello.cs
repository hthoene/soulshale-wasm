// A plugin in C# as a WebAssembly component: greets players when they join and answers
// /hello. Build and pack it:
//
//   sdk/dotnet/build.sh examples/hello-dotnet/HelloDotnet.csproj hello-dotnet.wasm
//   soulshale-wasm pack hello-dotnet.wasm --manifest examples/hello-dotnet/wasm-plugin.toml

using System.Runtime.CompilerServices;
using Soulshale;
using Soulshale.Abi;

public sealed class Hello : Plugin
{
    [ModuleInitializer]
    internal static void Init() => Register(new Hello());

    public override void Load(CoreTypes.Owner owner)
    {
        Log(LogLevel.Info, "hello from C#");
        Events.OnPlayerJoin((ref EventsApi.PlayerJoinEvent e) =>
            SendMessage(e.player, Plain($"Hello from C# in WebAssembly, {e.name}!")));
        Command("hello", run =>
        {
            run.Reply(Plain("Hello from C#!"));
            return 1;
        });
    }
}
