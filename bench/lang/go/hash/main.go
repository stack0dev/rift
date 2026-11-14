// The hash benchmark: the same program as bench/lang/rift/hash.rift. SHA-256 is written
// out with shifts, as the Rift program writes it, not taken from crypto/sha256, which
// uses the hardware's SHA instructions.
package main

import (
	"encoding/binary"
	"fmt"
	"os"
)

const size = 16777216

func buffer() []byte {
	var b []byte
	for i := 0; i < size; i++ {
		b = append(b, byte(i*31+(i>>8)))
	}
	return b
}

func fnv1a(b []byte) uint64 {
	h := uint64(14695981039346656037)
	for _, x := range b {
		h = (h ^ uint64(x)) * 1099511628211
	}
	return h
}

var k = [64]uint32{1116352408, 1899447441, 3049323471, 3921009573, 961987163, 1508970993, 2453635748, 2870763221, 3624381080, 310598401, 607225278, 1426881987, 1925078388, 2162078206, 2614888103, 3248222580, 3835390401, 4022224774, 264347078, 604807628, 770255983, 1249150122, 1555081692, 1996064986, 2554220882, 2821834349, 2952996808, 3210313671, 3336571891, 3584528711, 113926993, 338241895, 666307205, 773529912, 1294757372, 1396182291, 1695183700, 1986661051, 2177026350, 2456956037, 2730485921, 2820302411, 3259730800, 3345764771, 3516065817, 3600352804, 4094571909, 275423344, 430227734, 506948616, 659060556, 883997877, 958139571, 1322822218, 1537002063, 1747873779, 1955562222, 2024104815, 2227730452, 2361852424, 2428436474, 2756734187, 3204031479, 3329325298}

// compress runs one block of data from at. s holds the eight words of the state, then
// the 64 words of the message schedule.
func compress(s []uint32, data []byte, at int) {
	w := s
	t := 0
	for ; t < 16; t++ {
		w[8+t] = binary.BigEndian.Uint32(data[at+4*t:])
	}
	for ; t < 64; t++ {
		x := w[t-7]
		y := w[t+6]
		s0 := ((x >> 7) | (x << 25)) ^ ((x >> 18) | (x << 14)) ^ (x >> 3)
		s1 := ((y >> 17) | (y << 15)) ^ ((y >> 19) | (y << 13)) ^ (y >> 10)
		w[8+t] = w[t-8] + s0 + w[t+1] + s1
	}
	a, b, c, d, e, f, g, h := w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]
	for t = 0; t < 64; t++ {
		big1 := ((e >> 6) | (e << 26)) ^ ((e >> 11) | (e << 21)) ^ ((e >> 25) | (e << 7))
		choose := (e & f) ^ (^e & g)
		t1 := h + big1 + choose + k[t] + w[8+t]
		big0 := ((a >> 2) | (a << 30)) ^ ((a >> 13) | (a << 19)) ^ ((a >> 22) | (a << 10))
		majority := (a & b) ^ (a & c) ^ (b & c)
		t2 := big0 + majority
		h = g
		g = f
		f = e
		e = d + t1
		d = c
		c = b
		b = a
		a = t1 + t2
	}
	w[0] += a
	w[1] += b
	w[2] += c
	w[3] += d
	w[4] += e
	w[5] += f
	w[6] += g
	w[7] += h
}

func sha256(data []byte) []byte {
	s := make([]uint32, 72)
	copy(s, []uint32{1779033703, 3144134277, 1013904242, 2773480762, 1359893119, 2600822924, 528734635, 1541459225})
	n := len(data)
	whole := n / 64 * 64
	for at := 0; at < whole; at += 64 {
		compress(s, data, at)
	}
	tail := append(append([]byte{}, data[whole:]...), 128)
	for len(tail)%64 != 56 {
		tail = append(tail, 0)
	}
	tail = binary.BigEndian.AppendUint64(tail, uint64(n*8))
	for at := 0; at < len(tail); at += 64 {
		compress(s, tail, at)
	}
	var digest []byte
	for i := 0; i < 8; i++ {
		digest = binary.BigEndian.AppendUint32(digest, s[i])
	}
	return digest
}

func main() {
	part := "all"
	if len(os.Args) > 1 {
		part = os.Args[1]
	}
	b := buffer()
	if part == "build" {
		fmt.Println("build", len(b))
	}
	if part == "fnv" || part == "all" {
		fmt.Printf("fnv %016x\n", fnv1a(b))
	}
	if part == "sha" || part == "all" {
		fmt.Printf("sha %x\n", sha256(b))
	}
}
