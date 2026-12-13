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
	const width = 1024
	total := 0
	for y := 1; y < len(data)/width-1; y++ {
		for x := 1; x < width-1; x++ {
			sum := 0
			for row := y - 1; row <= y+1; row++ {
				p := row*width + x
				sum += int(data[p-1]) + int(data[p]) + int(data[p+1])
			}
			total += sum / 9
		}
	}
	fmt.Println(total)
}
