package main

import (
	"bytes"
	"encoding/csv"
	"fmt"
	"os"
	"strconv"
	"unicode/utf8"
)

func main() {
	data, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	rows, err := csv.NewReader(bytes.NewReader(data)).ReadAll()
	if err != nil {
		panic(err)
	}
	total, size := 0, 0
	for _, r := range rows {
		n, err := strconv.Atoi(r[2])
		if err != nil {
			panic(err)
		}
		total += n
		size += utf8.RuneCountInString(r[1])
	}
	fmt.Println(len(rows), total, size)
}
