package main

import (
	"bufio"
	"strings"
	"testing"
)

func TestJSONSequence(t *testing.T) {
	const head = "HTTP/1.1 200 OK\r\nContent-Length: 18\r\n\r\n"
	const first = head + `{"id":1,"ok":true}`
	const second = head + `{"id":2,"ok":true}`
	r := bufio.NewReader(strings.NewReader(first + second))
	for i := 1; i <= 2; i++ {
		if err := readAnswer(r, i); err != nil {
			t.Fatal(err)
		}
	}
	for _, response := range []string{
		second,
		strings.Replace(first, "200", "404", 1),
		strings.Replace(first, "18", "12", 1),
		first[:len(first)-1],
	} {
		if readAnswer(bufio.NewReader(strings.NewReader(response)), 1) == nil {
			t.Fatalf("accepted invalid response %q", response)
		}
	}
}

func TestPlainResponse(t *testing.T) {
	const answer = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc"
	r := bufio.NewReader(strings.NewReader(answer + answer))
	for i := 0; i < 2; i++ {
		if err := readAnswer(r, 0); err != nil {
			t.Fatal(err)
		}
	}
}
