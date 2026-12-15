package main

import (
	"fmt"
	"os"
)

func main() {
	data, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	if len(data) != 8388608 {
		panic("expected 8388608 bytes")
	}
	var total int64
	for i, b := range data {
		total += int64(i+1) * int64(b)
	}
	fmt.Println(total % 1000000007)
}
