// Package soulshale is the Go SDK of Soulshale's WebAssembly plugins. A plugin registers itself
// from init with Register; in Load it subscribes to events (OnPlayerJoin and the other On…
// functions), adds commands (Command) and calls the plugin API through the generated bindings
// in bindings/imports (one package per interface, e.g. soulshale_players_api), with Check for
// their results.
//
// Build a plugin with componentize-go (see build.sh); the result runs in the server's `wasm`
// layer like a plugin in any other language.
package soulshale

import (
	"errors"

	cb "github.com/hthoene/soulshale-wasm/sdk/go/bindings/exports/export_soulshale_guest_callbacks"
	lc "github.com/hthoene/soulshale-wasm/sdk/go/bindings/exports/export_soulshale_guest_lifecycle"
	_ "github.com/hthoene/soulshale-wasm/sdk/go/bindings/exports/wit_exports"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_commands_api"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_host"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_types"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_events_api"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_guest_later_fields"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_guest_lifecycle"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_players_api"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_translations_api"
	witTypes "go.bytecodealliance.org/pkg/wit/types"
)

// Plugin is what a plugin does in the steps of its lifecycle; each function may be nil.
type Plugin struct {
	// Load subscribes, adds commands and reads the configuration. owner is the owner this
	// instance serves (one instance per world with `threading = "per-owner"`).
	Load func(owner soulshale_core_types.Owner) error
	// Enable runs after the worlds exist.
	Enable func() error
	// Disable runs at shutdown or before a reload.
	Disable func() error
	// SaveState answers the state to keep over a reload.
	SaveState func() ([]byte, error)
	// RestoreState takes over the state of the build before.
	RestoreState func(state []byte) error
}

// Register makes p the plugin of this component. Call it from init.
func Register(p Plugin) {
	lc.Exports.Info = func() witTypes.Option[soulshale_guest_lifecycle.PluginInfo] {
		return witTypes.Some(soulshale_guest_lifecycle.PluginInfo{
			AbiMinor:     abiMinor,
			// The all-zero player UUID in a callback means "no player" (see wit/guest.wit).
			Flags:        1 << 31,
			SdkVersion:   "go",
			SaveState:    p.SaveState != nil,
			RestoreState: p.RestoreState != nil,
		})
	}
	lc.Exports.Load = func(owner soulshale_core_types.Owner) lc.Result {
		if p.Load == nil {
			return done(nil)
		}
		return done(p.Load(owner))
	}
	lc.Exports.Enable = func() lc.Result { return step(p.Enable) }
	lc.Exports.Disable = func() lc.Result { return step(p.Disable) }
	lc.Exports.SaveState = func() witTypes.Result[[]uint8, soulshale_core_types.Error] {
		if p.SaveState == nil {
			return witTypes.Ok[[]uint8, soulshale_core_types.Error](nil)
		}
		state, err := p.SaveState()
		if err != nil {
			return witTypes.Err[[]uint8](wire(err))
		}
		return witTypes.Ok[[]uint8, soulshale_core_types.Error](state)
	}
	lc.Exports.RestoreState = func(state []uint8) lc.Result {
		if p.RestoreState == nil {
			return done(nil)
		}
		return done(p.RestoreState(state))
	}
}

func step(f func() error) lc.Result {
	if f == nil {
		return done(nil)
	}
	return done(f())
}

func done(err error) lc.Result {
	if err != nil {
		return witTypes.Err[witTypes.Unit](wire(err))
	}
	return witTypes.Ok[witTypes.Unit, soulshale_core_types.Error](witTypes.Unit{})
}

// Error is a failed call of the plugin API, or the failure a plugin answers: a status code
// (StatusError, StatusNotFound, …) and the reason.
type Error struct {
	Code    int32
	Message string
}

func (e *Error) Error() string { return e.Message }

// Fail answers an error with a status code.
func Fail(code int32, message string) *Error { return &Error{Code: code, Message: message} }

// wire is an error as the plugin API's error record.
func wire(err error) soulshale_core_types.Error {
	var e *Error
	if errors.As(err, &e) {
		return soulshale_core_types.Error{Code: e.Code, Message: e.Message}
	}
	return soulshale_core_types.Error{Code: StatusError, Message: err.Error()}
}

// status is the status a callback answers for err; the reason goes to `last-error`.
func status(err error) int32 {
	if err == nil {
		return StatusOk
	}
	e := wire(err)
	cb.Failed = e.Message
	return e.Code
}

// Check turns the result of a binding call into its value and an error (an *Error).
func Check[T any](r witTypes.Result[T, soulshale_core_types.Error]) (T, error) {
	if r.IsErr() {
		e := r.Err()
		var zero T
		return zero, &Error{Code: e.Code, Message: e.Message}
	}
	return r.Ok(), nil
}

// Log writes a line to the server's log (LogLevelInfo, LogLevelWarn, …).
func Log(level uint32, message string) {
	soulshale_core_host.Log(level, message)
}

// Granted answers whether the owner of the server granted the plugin a capability, such as
// "commands.watch": one of optional-permissions in its manifest may be missing. It needs no
// capability itself. A layer up to 0.1.5 does not load a plugin that calls it.
func Granted(capability string) bool {
	return soulshale_core_host.Granted(capability)
}

// Plain is a text without formatting.
func Plain(text string) soulshale_core_types.Text {
	return soulshale_core_types.Text{Text: text, Format: TextFormatPlain}
}

// SendMessage sends a chat message to a player.
func SendMessage(player soulshale_core_types.Uuid, text soulshale_core_types.Text) error {
	_, err := Check(soulshale_players_api.SendMessage(player, text))
	return err
}

// Invocation is a run of a command.
type Invocation struct {
	soulshale_commands_api.CommandInvocation
}

// Player answers the player who runs the command, if a player does.
func (inv *Invocation) Player() (soulshale_core_types.Uuid, bool) {
	return inv.Sender.Entity, inv.Sender.Kind == SenderPlayer
}

// TypedAtConsole tells whether the line was typed at the server console: false for everything
// else that runs as the console, such as RCON, scheduled tasks, functions and other plugins, and
// on a server that does not tell. Only while the command runs.
func (inv *Invocation) TypedAtConsole() bool {
	typed, err := Check(soulshale_guest_later_fields.CommandFnInvocationSenderTyped())
	return err == nil && typed == TypedYes
}

// Reply sends a text to who runs the command: a player gets a chat message, the console a
// log line, with translated texts in English.
func (inv *Invocation) Reply(text soulshale_core_types.Text) error {
	if player, ok := inv.Player(); ok {
		return SendMessage(player, text)
	}
	line := text.Text
	if text.Format == TextFormatJson {
		if shown, err := Check(soulshale_translations_api.Plain(text)); err == nil {
			line = shown
		}
	}
	Log(LogLevelInfo, line)
	return nil
}

// CommandOption changes the node of a command.
type CommandOption func(*soulshale_commands_api.CommandNode)

// Permission requires a permission node (register it with soulshale_commands_api.RegisterPermission).
func Permission(node string) CommandOption {
	return func(n *soulshale_commands_api.CommandNode) { n.Permission = node }
}

// Level requires a permission level (0 = everyone .. 4 = owners).
func Level(level uint32) CommandOption {
	return func(n *soulshale_commands_api.CommandNode) { n.Level = level }
}

// Command adds the command /name without arguments: run answers its result value. Trees with
// arguments go through soulshale_commands_api.Add with a callback of Callback.
func Command(name string, run func(inv *Invocation) (int32, error), opts ...CommandOption) error {
	node := soulshale_commands_api.CommandNode{
		Parent:   NodeIndexRoot,
		Kind:     NodeLiteral,
		Name:     name,
		Executes: 1,
	}
	for _, o := range opts {
		o(&node)
	}
	execute := Callback(func(inv soulshale_commands_api.CommandInvocation, _ int32) witTypes.Result[int32, int32] {
		value, err := run(&Invocation{inv})
		if err != nil {
			return witTypes.Err[int32](status(err))
		}
		return witTypes.Ok[int32, int32](value)
	})
	_, err := Check(soulshale_commands_api.Add(soulshale_commands_api.CommandSpec{
		Nodes:   []soulshale_commands_api.CommandNode{node},
		Execute: execute,
	}))
	return err
}

// Callback registers f as a callback and answers its index for a spec of the plugin API. f
// must have the type of the callback's export (see bindings/exports/export_soulshale_guest_callbacks)
// without its callback and user parameters.
func Callback(f any) uint32 { return cb.Register(f) }

// SubscribeOption changes the subscription of a handler.
type SubscribeOption func(*soulshale_events_api.SubscribeSpec)

// Priority runs the handler at a priority (PriorityLow … PriorityMonitor, or any value between).
func Priority(p int32) SubscribeOption {
	return func(s *soulshale_events_api.SubscribeSpec) { s.Priority = p }
}

// IgnoreCancelled skips the handler for cancelled events.
func IgnoreCancelled() SubscribeOption {
	return func(s *soulshale_events_api.SubscribeSpec) { s.Flags |= SubscribeFlagIgnoreCancelled }
}

func subscribe(kind uint32, run any, opts []SubscribeOption) (uint64, error) {
	spec := soulshale_events_api.SubscribeSpec{Kind: kind, Run: Callback(run)}
	for _, o := range opts {
		o(&spec)
	}
	return Check(soulshale_events_api.Subscribe(spec))
}

// packed is the handler of an event whose record arrives packed: it unpacks the record, runs
// h and passes the record back when h changed it.
func packed[T any](unpack func(*reader) T, changed func(a, b *T) bool, publish func(T), h func(*T) error) func([]uint8) int32 {
	return func(block []uint8) int32 {
		r := reader{b: block}
		e := unpack(&r)
		if r.bad {
			cb.Failed = "a packed event record shorter than its fields"
			return StatusInvalidArgument
		}
		s := status(h(&e))
		// The block is unchanged: unpacking it again gives the record as it came. What h
		// changed counts also when it failed after that.
		r = reader{b: block}
		before := unpack(&r)
		if changed(&before, &e) {
			publish(e)
		}
		return s
	}
}

// plain is the handler of an event whose record is plain data.
func plain[T any](changed func(a, b *T) bool, publish func(T), h func(*T) error) func(T) int32 {
	return func(e T) int32 {
		before := e
		s := status(h(&e))
		if changed(&before, &e) {
			publish(e)
		}
		return s
	}
}

func changedList(a, b int, differs func(i int) bool) bool {
	if a != b {
		return true
	}
	for i := 0; i < a; i++ {
		if differs(i) {
			return true
		}
	}
	return false
}
