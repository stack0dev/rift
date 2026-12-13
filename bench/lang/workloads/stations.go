package main

import (
	"fmt"
	"maps"
	"os"
	"slices"
	"strconv"
	"strings"
)

func main() {
	type stats struct{ n, total, low, high int64 }
	cities := make(map[string]stats)
	for _, path := range os.Args[1:] {
		b, err := os.ReadFile(path)
		if err != nil {
			panic(err)
		}
		for line := range strings.SplitSeq(string(b), "\n") {
			if line == "" {
				continue
			}
			key, raw, _ := strings.Cut(line, ";")
			t, err := strconv.ParseInt(strings.Replace(raw, ".", "", 1), 10, 64)
			if err != nil {
				panic(err)
			}
			s := cities[key]
			if s.n == 0 {
				s.low = t
				s.high = t
				key = strings.Clone(key)
			}
			s.n++
			s.total += t
			s.low = min(s.low, t)
			s.high = max(s.high, t)
			cities[key] = s
		}
	}
	for _, city := range slices.Sorted(maps.Keys(cities)) {
		s := cities[city]
		fmt.Println(city, s.n, s.total, s.low, s.high)
	}
}
