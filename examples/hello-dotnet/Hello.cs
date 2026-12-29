// A plugin in C# as a WebAssembly component: greets players when they join, answers
// /hello and offers two functions to other plugins. Build and pack it:
//
//   sdk/dotnet/build.sh examples/hello-dotnet/HelloDotnet.csproj hello-dotnet.wasm
//   soulshale-wasm pack hello-dotnet.wasm --manifest examples/hello-dotnet/wasm-plugin.toml

using System.Runtime.CompilerServices;
using Soulshale;
using Soulshale.Abi;

public sealed class Hello : Plugin
{
    // What players read when they join; {name} is the player's name.
    private string greeting = "Hello from C# in WebAssembly, {name}!";

    [ModuleInitializer]
    internal static void Init() => Register(new Hello());

    public override void Load(CoreTypes.Owner owner)
    {
        Log(LogLevel.Info, "hello from C#");
        Events.OnPlayerJoin((ref EventsApi.PlayerJoinEvent e) =>
            SendMessage(e.player, Plain(greeting.Replace("{name}", e.name))));
        Command("hello", run =>
        {
            run.Reply(new CoreTypes.Text(
                "{\"text\":\"Hello from C#!\",\"color\":\"gold\"}", TextFormat.Json));
            return 1;
        });
        // Functions for other plugins. Open: every plugin may call it, so only for what gives no
        // power. Restricted: the server's owner decides which WebAssembly plugins may call it.
        new ApiOffer("hello-dotnet", 1, 0)
            .Open("greeting", call => new Data { ["text"] = greeting.Replace("{name}", call.Request.Text("name")) })
            .Restricted("set_greeting", call =>
            {
                greeting = call.Request.Text("text");
                return new Data();
            })
            .Register();
    }
}
