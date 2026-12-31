package soulshale

import (
	"errors"
	"fmt"

	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_host"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_types"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_interop_api"
	witTypes "go.bytecodealliance.org/pkg/wit/types"
)

// Functions plugins offer each other, whatever they are built on. The guide for authors, with what
// is open and what is restricted:
// https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md

// Data is a request or an answer: named fields. A value is nil, a bool, an int, int32, int64 or
// uint32 (read as int64), a float64, a string, a []byte, an []any or a Data.
//
// Its methods fail with InteropStatusUnclear when the field is missing or of another type: in the
// answer of a call this means that the function ran, so never call again. Those of a FunctionCall
// fail with StatusInvalidArgument.
type Data map[string]any

func field[T any](d Data, name string) (T, error) {
	v, ok := d[name].(T)
	if !ok {
		return v, Fail(InteropStatusUnclear, fmt.Sprintf("the field %s has the type %T, not %T", name, d[name], v))
	}
	return v, nil
}

// asked is what a field of a request gives: nothing ran that an error could be unclear about.
func asked[T any](v T, err error) (T, error) {
	var e *Error
	if errors.As(err, &e) {
		err = Fail(StatusInvalidArgument, e.Message)
	}
	return v, err
}

// Text is a field that is a text.
func (d Data) Text(name string) (string, error) { return field[string](d, name) }

// Int is a field that is a whole number.
func (d Data) Int(name string) (int64, error) { return field[int64](d, name) }

// Bool is a field that is true or false.
func (d Data) Bool(name string) (bool, error) { return field[bool](d, name) }

// Float is a field that is a number.
func (d Data) Float(name string) (float64, error) {
	if v, ok := d[name].(int64); ok {
		return float64(v), nil
	}
	return field[float64](d, name)
}

// FunctionCall is a call of a function this plugin offers. Its fields are the request.
type FunctionCall struct {
	Data
	// Caller is the id of the plugin that calls. The server says it.
	Caller string
	// CallerKind is what kind of plugin that is (PluginKindNative, …).
	CallerKind uint32
}

// Text is a field of the request that is a text.
func (c *FunctionCall) Text(name string) (string, error) { return asked(c.Data.Text(name)) }

// Int is a field of the request that is a whole number.
func (c *FunctionCall) Int(name string) (int64, error) { return asked(c.Data.Int(name)) }

// Bool is a field of the request that is true or false.
func (c *FunctionCall) Bool(name string) (bool, error) { return asked(c.Data.Bool(name)) }

// Float is a field of the request that is a number.
func (c *FunctionCall) Float(name string) (float64, error) { return asked(c.Data.Float(name)) }

// Answer is the answer a function still owes. Without one within 30 seconds the caller gets
// InteropStatusUnclear.
type Answer struct {
	call uint64
	done bool
}

// Send answers the call. With an error the caller gets its text.
func (a *Answer) Send(data Data, err error) error {
	if a.done {
		return Fail(StatusNotFound, "the call is answered already")
	}
	a.done = true
	code, bytes := result(data, err)
	_, err = Check(soulshale_interop_api.Answer(a.call, code, bytes))
	return err
}

// result is the result of a function that ran. An error of it never tells the caller that nothing
// happened: the codes that say so may come from anything the function did after something else.
func result(data Data, err error) (int32, []byte) {
	if err == nil {
		var bytes []byte
		if bytes, err = encode(data); err == nil {
			return StatusOk, bytes
		}
	}
	var e *Error
	if errors.As(err, &e) && e.Code == InteropStatusUnclear {
		return InteropStatusUnclear, []byte(e.Message)
	}
	return StatusError, []byte(err.Error())
}

type offered struct {
	now   func(call *FunctionCall) (Data, error)
	later func(call *FunctionCall, answer *Answer) error
}

// ApiOffer is what Offer builds: each function is open or restricted.
type ApiOffer struct {
	spec      soulshale_interop_api.ApiSpec
	functions []offered
}

// Offer offers functions to other plugins, in Load. The name is the plugin's id, or its id, `:` and
// a name of its own. Raise minor when you add something, major when old callers would break.
//
//	_, err := ss.Offer("shop", 1, 0).
//		Open("price", price).
//		Restricted("give_money", giveMoney).
//		Register()
func Offer(name string, major, minor uint32) *ApiOffer {
	return &ApiOffer{spec: soulshale_interop_api.ApiSpec{
		Name: name, Major: major, Minor: minor, Later: OwnerGlobal,
	}}
}

func (o *ApiOffer) add(access uint32, name string, f offered) *ApiOffer {
	o.spec.Functions = append(o.spec.Functions, soulshale_interop_api.FunctionSpec{Access: access, Name: name})
	o.functions = append(o.functions, f)
	return o
}

// Open adds a function every plugin may call. Only for what gives the caller no power: asking for a
// price.
func (o *ApiOffer) Open(name string, run func(call *FunctionCall) (Data, error)) *ApiOffer {
	return o.add(FunctionAccessOpen, name, offered{now: run})
}

// Restricted adds a function a WebAssembly plugin may call only after the server's owner allowed it:
// for everything else, such as giving money.
func (o *ApiOffer) Restricted(name string, run func(call *FunctionCall) (Data, error)) *ApiOffer {
	return o.add(FunctionAccessRestricted, name, offered{now: run})
}

// OpenLater is Open for a function that answers later. An error it returns is its answer.
func (o *ApiOffer) OpenLater(name string, run func(call *FunctionCall, answer *Answer) error) *ApiOffer {
	return o.add(FunctionAccessOpen, name, offered{later: run})
}

// RestrictedLater is Restricted for a function that answers later. An error it returns is its answer.
func (o *ApiOffer) RestrictedLater(name string, run func(call *FunctionCall, answer *Answer) error) *ApiOffer {
	return o.add(FunctionAccessRestricted, name, offered{later: run})
}

// Register offers the functions and answers the handle for soulshale_interop_api.Withdraw.
func (o *ApiOffer) Register() (uint64, error) {
	o.spec.Run = Callback(o.run)
	return Check(soulshale_interop_api.Offer(o.spec))
}

func (o *ApiOffer) run(c soulshale_interop_api.FunctionCall, sink uint32) witTypes.Result[witTypes.Unit, int32] {
	end := func(code int32, bytes []byte) witTypes.Result[witTypes.Unit, int32] {
		if len(bytes) > 0 {
			soulshale_core_host.ByteSinkWrite(sink, bytes)
		}
		if code != StatusOk {
			return witTypes.Err[witTypes.Unit](code)
		}
		return witTypes.Ok[witTypes.Unit, int32](witTypes.Unit{})
	}
	if int(c.Function) >= len(o.functions) {
		return end(StatusNotFound, []byte("there is no such function"))
	}
	data, err := decode(c.Data)
	if err != nil {
		return end(StatusInvalidArgument, []byte(err.Error()))
	}
	f, call := o.functions[c.Function], &FunctionCall{data, c.Caller, c.CallerKind}
	if f.now != nil {
		return end(result(f.now(call)))
	}
	if c.Flags&CallFlagLater == 0 {
		return end(InteropStatusBusy, []byte("this function answers later: call it with CallLater"))
	}
	answer := &Answer{call: c.Call}
	if err := f.later(call, answer); err != nil && !answer.done {
		answer.done = true
		return end(result(nil, err))
	}
	return end(InteropStatusPending, nil)
}

// PluginApi is the functions another plugin offers, to call them from Enable on. They are found at
// their first call, and again when the other plugin was reloaded.
//
// The code of an error (*Error) says whether the function ran. It did not with InteropStatusBusy (try
// again later), StatusDenied (the console names the command that allows it), StatusNotFound,
// StatusDisabled, StatusLimit, StatusInvalidArgument and StatusWrongPhase. After
// InteropStatusUnclear it MAY have run, or it ran and its answer cannot be read: never call again.
type PluginApi struct {
	name         string
	major, minor uint32
	found        map[string]uint64
}

// NewPluginApi is the functions offered as name, in this major version and at least this minor one.
func NewPluginApi(name string, major, minor uint32) *PluginApi {
	return &PluginApi{name, major, minor, map[string]uint64{}}
}

func (p *PluginApi) find(function string) (uint64, error) {
	number, err := Check(soulshale_interop_api.Find(p.name, p.major, p.minor, function))
	if err == nil {
		p.found[function] = number
	}
	return number, err
}

// Has is whether the other plugin is there and has the function.
func (p *PluginApi) Has(function string) bool {
	_, err := p.find(function)
	return err == nil
}

// with runs call with the number of a function. The number of an API that went away answers
// StatusNotFound: then the function has another one. With the same number the answer came from the
// function itself, which must not run twice.
func with[T any](p *PluginApi, function string, request Data, call func(soulshale_interop_api.CallRequest) (T, error)) (T, error) {
	var none T
	bytes, err := encode(request)
	if err != nil {
		return none, err
	}
	number, known := p.found[function]
	if !known {
		if number, err = p.find(function); err != nil {
			return none, err
		}
	}
	out, err := call(soulshale_interop_api.CallRequest{Function: number, Data: bytes})
	var e *Error
	if known && errors.As(err, &e) && e.Code == StatusNotFound {
		again, missing := p.find(function)
		if missing != nil {
			return none, missing
		}
		if again != number {
			return call(soulshale_interop_api.CallRequest{Function: again, Data: bytes})
		}
	}
	return out, err
}

func readAnswer(bytes []byte) (Data, error) {
	data, err := decode(bytes)
	if err != nil {
		return nil, Fail(InteropStatusUnclear, "the function ran, but its answer is lost: "+err.Error())
	}
	return data, nil
}

// Call calls a function now and answers what it answers.
func (p *PluginApi) Call(function string, request Data) (Data, error) {
	bytes, err := with(p, function, request, func(r soulshale_interop_api.CallRequest) ([]uint8, error) {
		return Check(soulshale_interop_api.Call(true, r))
	})
	if err != nil {
		return nil, err
	}
	return readAnswer(bytes)
}

var (
	// replies are the calls whose answers are still to come, by their numbers.
	replies = map[uint64]func(Data, error) error{}
	// replyRun is the callback of all of them.
	replyRun uint32
)

// CallLater calls a function as a task of its plugin; reply gets the answer on owner, exactly once,
// after 30 seconds at the latest. Nobody waits. After an error here reply does not run.
func (p *PluginApi) CallLater(owner soulshale_core_types.Owner, function string, request Data, reply func(answer Data, err error) error) error {
	if replyRun == 0 {
		replyRun = Callback(func(r soulshale_interop_api.CallReply) witTypes.Result[witTypes.Unit, int32] {
			reply, ok := replies[r.Call]
			delete(replies, r.Call)
			var err error
			switch {
			case !ok:
			case r.Status == StatusOk:
				err = reply(readAnswer(r.Data))
			default:
				err = reply(nil, Fail(r.Status, r.Error))
			}
			if err != nil {
				return witTypes.Err[witTypes.Unit](status(err))
			}
			return witTypes.Ok[witTypes.Unit, int32](witTypes.Unit{})
		})
	}
	call, err := with(p, function, request, func(r soulshale_interop_api.CallRequest) (uint64, error) {
		return Check(soulshale_interop_api.CallLater(r, soulshale_interop_api.ReplySpec{Owner: owner, Run: replyRun}))
	})
	if err == nil {
		replies[call] = reply
	}
	return err
}
