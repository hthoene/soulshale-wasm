// A plugin in Go as a WebAssembly component: greets players when they join, answers /hello and
// offers two functions to other plugins. Build and pack it:
//
//	sdk/go/build.sh examples/hello-go hello-go.wasm
//	soulshale-wasm pack hello-go.wasm --manifest examples/hello-go/wasm-plugin.toml
package main

import (
	"strings"

	ss "github.com/hthoene/soulshale-wasm/sdk/go"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_types"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_events_api"
)

func init() {
	ss.Register(ss.Plugin{Load: load})
}

// greeting is what players read when they join; {name} is the player's name.
var greeting = "Hello from Go in WebAssembly, {name}!"

func greet(name string) string { return strings.ReplaceAll(greeting, "{name}", name) }

func load(soulshale_core_types.Owner) error {
	ss.Log(ss.LogLevelInfo, "hello from Go")
	_, err := ss.OnPlayerJoin(func(e *soulshale_events_api.PlayerJoinEvent) error {
		return ss.SendMessage(e.Player, ss.Plain(greet(e.Name)))
	})
	if err != nil {
		return err
	}
	// Functions for other plugins. Open: every plugin may call it, so only for what gives no power.
	// Restricted: the server's owner decides which WebAssembly plugins may call it.
	_, err = ss.Offer("hello-go", 1, 0).
		Open("greeting", func(call *ss.FunctionCall) (ss.Data, error) {
			name, err := call.Text("name")
			return ss.Data{"text": greet(name)}, err
		}).
		Restricted("set_greeting", func(call *ss.FunctionCall) (ss.Data, error) {
			text, err := call.Text("text")
			if err == nil {
				greeting = text
			}
			return ss.Data{}, err
		}).
		Register()
	if err != nil {
		return err
	}
	return ss.Command("hello", func(inv *ss.Invocation) (int32, error) {
		return 1, inv.Reply(soulshale_core_types.Text{
			Text:   `{"text":"Hello from Go!","color":"gold"}`,
			Format: ss.TextFormatJson,
		})
	})
}

func main() {}
