package main

import (
	"bytes"
	"fmt"
	"os"
)

func main() {
	data, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	var out []byte
	for i := 0; i < len(data); {
		start, v := i, data[i]
		i++
		for i < len(data) && i-start < 255 && data[i] == v {
			i++
		}
		out = append(out, byte(i-start), v)
	}
	decoded := make([]byte, 0, len(data))
	for i := 0; i < len(out); i += 2 {
		for n := out[i]; n > 0; n-- {
			decoded = append(decoded, out[i+1])
		}
	}
	if !bytes.Equal(data, decoded) {
		panic("bad round trip")
	}
	fmt.Println(len(out))
}
