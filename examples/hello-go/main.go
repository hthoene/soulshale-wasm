// A plugin in Go as a WebAssembly component: greets players when they join and answers
// /hello. Build and pack it:
//
//	sdk/go/build.sh examples/hello-go hello-go.wasm
//	soulshale-wasm pack hello-go.wasm --manifest examples/hello-go/wasm-plugin.toml
package main

import (
	ss "github.com/hthoene/soulshale-wasm/sdk/go"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_types"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_events_api"
)

func init() {
	ss.Register(ss.Plugin{Load: load})
}

func load(soulshale_core_types.Owner) error {
	ss.Log(ss.LogLevelInfo, "hello from Go")
	_, err := ss.OnPlayerJoin(func(e *soulshale_events_api.PlayerJoinEvent) error {
		return ss.SendMessage(e.Player, ss.Plain("Hello from Go in WebAssembly, "+e.Name+"!"))
	})
	if err != nil {
		return err
	}
	return ss.Command("hello", func(inv *ss.Invocation) (int32, error) {
		return 1, inv.Reply(ss.Plain("Hello from Go!"))
	})
}

func main() {}
