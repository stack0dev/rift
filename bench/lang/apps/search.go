// BM25 for the benchmark's printable ASCII documents and queries.
package main

import (
	"bufio"
	"encoding/json"
	"math"
	"os"
	"slices"
	"strings"
)

func words(line string) []string {
	return strings.FieldsFunc(strings.ToLower(line), func(c rune) bool {
		return !(c >= 'a' && c <= 'z' || c >= '0' && c <= '9')
	})
}

type posting struct {
	line       int
	tf, length float64
}

type hit struct {
	Line  int     `json:"line"`
	Score float64 `json:"score"`
	Text  string  `json:"text"`
}

func better(a, b hit) bool {
	return a.Score > b.Score || a.Score == b.Score && a.Line < b.Line
}

func main() {
	data, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	lines := strings.Split(strings.TrimSuffix(string(data), "\n"), "\n")
	index := make(map[string][]posting)
	total := 0
	for i, line := range lines {
		terms := words(line)
		counts := make(map[string]int)
		for _, word := range terms {
			counts[word]++
		}
		total += len(terms)
		for word, tf := range counts {
			index[word] = append(index[word], posting{i, float64(tf), float64(len(terms))})
		}
	}
	n := float64(len(lines))
	avg := float64(total) / n
	out := json.NewEncoder(os.Stdout)
	scanner := bufio.NewScanner(os.Stdin)
	for scanner.Scan() {
		scores := make(map[int]float64)
		seen := make(map[string]bool)
		for _, word := range words(scanner.Text()) {
			if seen[word] {
				continue
			}
			seen[word] = true
			rows := index[word]
			df := float64(len(rows))
			weight := math.Log(1 + (n-df+0.5)/(df+0.5))
			for _, r := range rows {
				norm := 1.2 * (0.25 + 0.75*r.length/avg)
				scores[r.line] += weight * r.tf * 2.2 / (r.tf + norm)
			}
		}
		best := make([]hit, 0, 11)
		for i, score := range scores {
			h := hit{i + 1, score, lines[i]}
			if len(best) == 10 && !better(h, best[9]) {
				continue
			}
			j := len(best)
			for j > 0 && better(h, best[j-1]) {
				j--
			}
			best = slices.Insert(best, j, h)
			if len(best) > 10 {
				best = best[:10]
			}
		}
		if err := out.Encode(best); err != nil {
			panic(err)
		}
	}
	if err := scanner.Err(); err != nil {
		panic(err)
	}
}
