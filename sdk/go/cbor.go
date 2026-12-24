package soulshale

import (
	"encoding/binary"
	"fmt"
	"math"
	"sort"
	"unicode/utf8"
)

// The data plugins send each other, as bytes: CBOR (RFC 8949) with exactly the types of Data. It is
// written in the shortest form, fields in the order of their names' bytes, numbers with a point as
// 64 bits. Read are numbers with a point of every length; tags, lengths left open, other keys than
// text and a field that comes twice are refused.

// maxDepth is how deep lists and fields may lie in each other.
const maxDepth = 32

func broken(why string) error {
	return Fail(StatusInvalidArgument, "the data is not readable: "+why)
}

func head(out []byte, kind byte, n uint64) []byte {
	kind <<= 5
	switch {
	case n < 24:
		return append(out, kind|byte(n))
	case n <= math.MaxUint8:
		return append(out, kind|24, byte(n))
	case n <= math.MaxUint16:
		return binary.BigEndian.AppendUint16(append(out, kind|25), uint16(n))
	case n <= math.MaxUint32:
		return binary.BigEndian.AppendUint32(append(out, kind|26), uint32(n))
	}
	return binary.BigEndian.AppendUint64(append(out, kind|27), n)
}

func writeInt(out []byte, v int64) []byte {
	if v < 0 {
		return head(out, 1, uint64(-1-v))
	}
	return head(out, 0, uint64(v))
}

func writeText(out []byte, v string) ([]byte, error) {
	if !utf8.ValidString(v) {
		return nil, Fail(StatusInvalidArgument, "a text to send is not UTF-8")
	}
	return append(head(out, 3, uint64(len(v))), v...), nil
}

func write(out []byte, v any, depth int) ([]byte, error) {
	switch v := v.(type) {
	case nil:
		return append(out, 0xf6), nil
	case bool:
		if v {
			return append(out, 0xf5), nil
		}
		return append(out, 0xf4), nil
	case int:
		return writeInt(out, int64(v)), nil
	case int32:
		return writeInt(out, int64(v)), nil
	case int64:
		return writeInt(out, v), nil
	case uint32:
		return writeInt(out, int64(v)), nil
	case float32:
		return write(out, float64(v), depth)
	case float64:
		return binary.BigEndian.AppendUint64(append(out, 0xfb), math.Float64bits(v)), nil
	case string:
		return writeText(out, v)
	case []byte:
		return append(head(out, 2, uint64(len(v))), v...), nil
	case map[string]any:
		return write(out, Data(v), depth)
	case []any:
		if depth == maxDepth {
			return nil, Fail(StatusLimit, "the data lies too deep")
		}
		out = head(out, 4, uint64(len(v)))
		for _, item := range v {
			var err error
			if out, err = write(out, item, depth+1); err != nil {
				return nil, err
			}
		}
		return out, nil
	case Data:
		if depth == maxDepth {
			return nil, Fail(StatusLimit, "the data lies too deep")
		}
		names := make([]string, 0, len(v))
		for name := range v {
			names = append(names, name)
		}
		sort.Strings(names)
		out = head(out, 5, uint64(len(v)))
		for _, name := range names {
			var err error
			if out, err = writeText(out, name); err != nil {
				return nil, err
			}
			if out, err = write(out, v[name], depth+1); err != nil {
				return nil, err
			}
		}
		return out, nil
	}
	return nil, Fail(StatusInvalidArgument, fmt.Sprintf("a value of the type %T cannot be sent", v))
}

func encode(data Data) ([]byte, error) { return write(nil, data, 0) }

type cborReader struct{ rest []byte }

func (r *cborReader) take(n uint64) ([]byte, error) {
	if n > uint64(len(r.rest)) {
		return nil, broken("it ends too early")
	}
	taken := r.rest[:n]
	r.rest = r.rest[n:]
	return taken, nil
}

// head reads the start of a value: its kind, the low bits of its first byte and its number.
func (r *cborReader) head() (kind, low byte, n uint64, err error) {
	first, err := r.take(1)
	if err != nil {
		return 0, 0, 0, err
	}
	kind, low = first[0]>>5, first[0]&0x1f
	if low < 24 {
		return kind, low, uint64(low), nil
	}
	if low > 27 {
		return 0, 0, 0, broken("a length is left open")
	}
	number, err := r.take(1 << (low - 24))
	for _, b := range number {
		n = n<<8 | uint64(b)
	}
	return kind, low, n, err
}

func (r *cborReader) text(n uint64) (string, error) {
	b, err := r.take(n)
	if err != nil {
		return "", err
	}
	if !utf8.Valid(b) {
		return "", broken("a text is not UTF-8")
	}
	return string(b), nil
}

func (r *cborReader) value(depth int) (any, error) {
	kind, low, n, err := r.head()
	if err != nil {
		return nil, err
	}
	if kind <= 1 && n > math.MaxInt64 {
		return nil, broken("a number has more than 64 bits")
	}
	if (kind == 4 || kind == 5) && depth == maxDepth {
		return nil, broken("it lies too deep")
	}
	switch kind {
	case 0:
		return int64(n), nil
	case 1:
		return -1 - int64(n), nil
	case 2:
		b, err := r.take(n)
		return append([]byte{}, b...), err
	case 3:
		return r.text(n)
	case 4:
		// Every item takes a byte at least, so a wrong count ends with the data.
		list := []any{}
		for ; n > 0; n-- {
			item, err := r.value(depth + 1)
			if err != nil {
				return nil, err
			}
			list = append(list, item)
		}
		return list, nil
	case 5:
		fields := Data{}
		for ; n > 0; n-- {
			kind, _, length, err := r.head()
			if err != nil {
				return nil, err
			}
			if kind != 3 {
				return nil, broken("a field's name is no text")
			}
			name, err := r.text(length)
			if err != nil {
				return nil, err
			}
			if _, twice := fields[name]; twice {
				return nil, broken("a field is there twice")
			}
			if fields[name], err = r.value(depth + 1); err != nil {
				return nil, err
			}
		}
		return fields, nil
	case 7:
		switch low {
		case 20, 21:
			return low == 21, nil
		case 22:
			return nil, nil
		case 25:
			return half(uint16(n)), nil
		case 26:
			return float64(math.Float32frombits(uint32(n))), nil
		case 27:
			return math.Float64frombits(n), nil
		}
		return nil, broken("it has a type plugins do not exchange")
	}
	return nil, broken("it has a tag")
}

// half is a number with a point of 16 bits.
func half(bits uint16) float64 {
	exponent, fraction := int(bits>>10&0x1f), float64(bits&0x3ff)
	var v float64
	switch {
	case exponent == 0:
		v = math.Ldexp(fraction, -24)
	case exponent < 31:
		v = math.Ldexp(fraction+1024, exponent-25)
	case fraction == 0:
		v = math.Inf(1)
	default:
		return math.NaN()
	}
	if bits&0x8000 != 0 {
		return -v
	}
	return v
}

func decode(b []byte) (Data, error) {
	r := cborReader{b}
	v, err := r.value(0)
	if err != nil {
		return nil, err
	}
	if len(r.rest) != 0 {
		return nil, broken("there is more behind it")
	}
	data, ok := v.(Data)
	if !ok {
		return nil, broken("it has no fields")
	}
	return data, nil
}
