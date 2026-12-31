package soulshale

import (
	"bytes"
	"encoding/hex"
	"errors"
	"math"
	"reflect"
	"testing"
)

// The bytes every SDK writes for the same data.
const sample = "a76362696e430001ff64646f6e65f5646974656d676469616d6f6e64646c6973748401383f1a00010000a0636d696e3b7fffffffffffffff646e6f6e65f6657072696365fb4029000000000000"

func TestDataHasTheBytesOfEverySdk(t *testing.T) {
	data := Data{
		"item": "diamond", "price": 12.5, "done": true, "none": nil, "bin": []byte{0, 1, 255},
		"list": []any{int64(1), int64(-64), int64(65536), Data{}}, "min": int64(math.MinInt64),
	}
	want, _ := hex.DecodeString(sample)
	got, err := encode(data)
	if err != nil || !bytes.Equal(got, want) {
		t.Fatalf("%x %v", got, err)
	}
	back, err := decode(got)
	if err != nil || !reflect.DeepEqual(back, data) {
		t.Fatalf("%v %v", back, err)
	}
	for cut := range want {
		if _, err := decode(want[:cut]); err == nil {
			t.Fatalf("%d bytes are readable", cut)
		}
	}
	for _, bad := range []string{"a1616101ff", "bf616101ff", "a10101", "a2616101616102", "c1a0", "01", "a161611bffffffffffffffff", "a161ff01"} {
		b, _ := hex.DecodeString(bad)
		if got, err := decode(b); err == nil {
			t.Errorf("%s is readable: %v", bad, got)
		}
	}
	if got, err := decode([]byte{0xa1, 0x61, 'a', 0xf9, 0x3e, 0x00}); err != nil || got["a"] != 1.5 {
		t.Errorf("%v %v", got, err)
	}
}

// Who cannot read an answer must not take it for a call that did not run, and pay again.
func TestAnUnreadableAnswerIsUnclear(t *testing.T) {
	code := func(err error) int32 {
		var e *Error
		if !errors.As(err, &e) {
			t.Fatalf("%v is no *Error", err)
		}
		return e.Code
	}
	answer, call := Data{"given": "yes"}, &FunctionCall{Data: Data{"amount": "many"}}
	_, missing := answer.Int("none")
	_, other := answer.Bool("given")
	_, broken := readAnswer([]byte{0x61})
	for _, err := range []error{missing, other, broken} {
		if code(err) != InteropStatusUnclear {
			t.Errorf("an answer: %v", err)
		}
	}
	_, bad := call.Int("amount")
	if code(bad) != StatusInvalidArgument {
		t.Errorf("a request: %v", bad)
	}
	if ended, text := result(nil, bad); ended != StatusError || len(text) == 0 {
		t.Errorf("a function that cannot read its request ends with %d", ended)
	}
}
