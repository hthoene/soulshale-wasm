package soulshale

import (
	"encoding/binary"
	"math"
)

// reader reads a packed event record: its fields in order, little-endian; strings and bytes as
// a u32 length and the bytes, lists as a u32 count and the elements. Past the end it answers
// zero values and marks the record bad.
type reader struct {
	b   []byte
	at  int
	bad bool
}

func (r *reader) take(n int) []byte {
	if n < 0 || len(r.b)-r.at < n {
		r.bad = true
		r.at = len(r.b)
		return nil
	}
	s := r.b[r.at : r.at+n]
	r.at += n
	return s
}

func (r *reader) u8() uint8 {
	if s := r.take(1); s != nil {
		return s[0]
	}
	return 0
}

func (r *reader) u16() uint16 {
	if s := r.take(2); s != nil {
		return binary.LittleEndian.Uint16(s)
	}
	return 0
}

func (r *reader) u32() uint32 {
	if s := r.take(4); s != nil {
		return binary.LittleEndian.Uint32(s)
	}
	return 0
}

func (r *reader) u64() uint64 {
	if s := r.take(8); s != nil {
		return binary.LittleEndian.Uint64(s)
	}
	return 0
}

func (r *reader) i8() int8      { return int8(r.u8()) }
func (r *reader) i16() int16    { return int16(r.u16()) }
func (r *reader) i32() int32    { return int32(r.u32()) }
func (r *reader) i64() int64    { return int64(r.u64()) }
func (r *reader) f32() float32  { return math.Float32frombits(r.u32()) }
func (r *reader) f64() float64  { return math.Float64frombits(r.u64()) }
func (r *reader) boolean() bool { return r.u8() != 0 }
func (r *reader) str() string   { return string(r.bytes()) }

func (r *reader) bytes() []byte {
	n := r.u32()
	s := r.take(int(n))
	out := make([]byte, len(s))
	copy(out, s)
	return out
}

// count is the count of a list; never more than the bytes left, so a bad count cannot make a
// large allocation.
func (r *reader) count() int {
	n := int(r.u32())
	if n > len(r.b)-r.at {
		r.bad = true
		return 0
	}
	return n
}
