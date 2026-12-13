package main

import (
	"fmt"
	"os"
	"strings"
)

func main() {
	b, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	total, n := 0, 0
	for _, r := range strings.ReplaceAll(string(b), "東京", "東京駅") {
		total += int(r)
		n++
	}
	fmt.Println(n, total)
}
