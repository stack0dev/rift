package main

import (
	"fmt"
	"os"
	"regexp"
	"strings"
)

func main() {
	data, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	re := regexp.MustCompile("^(GET|POST) /items/[0-9]+ 2[0-9][0-9]$")
	n := 0
	for line := range strings.SplitSeq(string(data), "\n") {
		if re.MatchString(line) {
			n++
		}
	}
	fmt.Println(n)
}
