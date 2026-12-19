// Package export_soulshale_guest_lifecycle holds the lifecycle exports; the SDK sets Exports
// (see soulshale.Register).
package export_soulshale_guest_lifecycle

import (
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_types"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_guest_lifecycle"
	witTypes "go.bytecodealliance.org/pkg/wit/types"
)

// Result is the result of a lifecycle step.
type Result = witTypes.Result[witTypes.Unit, soulshale_core_types.Error]

// Exports are the lifecycle functions of the plugin.
var Exports struct {
	Info         func() witTypes.Option[soulshale_guest_lifecycle.PluginInfo]
	Load         func(owner soulshale_core_types.Owner) Result
	Enable       func() Result
	Disable      func() Result
	SaveState    func() witTypes.Result[[]uint8, soulshale_core_types.Error]
	RestoreState func(state []uint8) Result
}

// Info is `info`: none without a registered plugin.
func Info() witTypes.Option[soulshale_guest_lifecycle.PluginInfo] {
	if Exports.Info == nil {
		return witTypes.None[soulshale_guest_lifecycle.PluginInfo]()
	}
	return Exports.Info()
}

// Load is `load`.
func Load(owner soulshale_core_types.Owner) Result {
	return Exports.Load(owner)
}

// Enable is `enable`.
func Enable() Result {
	return Exports.Enable()
}

// Disable is `disable`.
func Disable() Result {
	return Exports.Disable()
}

// SaveState is `save-state`.
func SaveState() witTypes.Result[[]uint8, soulshale_core_types.Error] {
	return Exports.SaveState()
}

// RestoreState is `restore-state`.
func RestoreState(state []uint8) Result {
	return Exports.RestoreState(state)
}
