// Standard-library alternatives for selected benchmark programs.
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"slices"
	"strconv"
	"strings"
)

type node struct{ left, right int }

func makeTree(nodes *[]node, depth int) int {
	if depth == 0 {
		return 0
	}
	left := makeTree(nodes, depth-1)
	right := makeTree(nodes, depth-1)
	*nodes = append(*nodes, node{left, right})
	return len(*nodes)
}
func check(nodes []node, root int) int {
	if root == 0 {
		return 1
	}
	n := nodes[root-1]
	return 1 + check(nodes, n.left) + check(nodes, n.right)
}
func main() {
	switch os.Args[1] {
	case "trees":
		long := make([]node, 0, 65535)
		root := makeTree(&long, 16)
		total := 0
		nodes := make([]node, 0, 65535)
		for d := 4; d <= 16; d += 4 {
			for i := 0; i < 64; i++ {
				nodes = nodes[:0]
				short := makeTree(&nodes, d)
				total += check(nodes, short)
			}
		}
		fmt.Println(total, check(long, root))
	case "loop":
		// The full nonnegative sum fits in int64.
		var total int64
		for i := int64(0); i < 100000000; i++ {
			total += i * 7
		}
		fmt.Println(total % 1000000007)
	case "sieve":
		const n = 5000000
		c := make([]bool, n+1)
		count := 0
		for p := 2; p <= n; p++ {
			if !c[p] {
				count++
				for m := p * p; m <= n; m += p {
					c[m] = true
				}
			}
		}
		fmt.Println(count)
	case "sort":
		xs := make([]int64, 1000000)
		seed := int64(42)
		for i := range xs {
			seed = seed * 48271 % 2147483647
			xs[i] = seed % 1000000
		}
		slices.Sort(xs)
		var sum int64
		for j := 0; j < len(xs); j += 1000 {
			sum = (sum*31 + xs[j]) % 1000000007
		}
		fmt.Println(xs[0], xs[len(xs)-1], sum)
	case "wordfreq":
		syl := []string{"ka", "lo", "mi", "ne", "su", "ta", "ri", "po"}
		var b strings.Builder
		b.Grow(7000000)
		seed := int64(12345)
		for i := 0; i < 1000000; i++ {
			if i > 0 {
				b.WriteByte(' ')
			}
			seed = seed * 48271 % 2147483647
			b.WriteString(syl[seed%8])
			b.WriteString(syl[(seed/8)%8])
			b.WriteString(syl[(seed/64)%8])
		}
		counts := map[string]int{}
		for w := range strings.SplitSeq(b.String(), " ") {
			counts[w]++
		}
		best := 0
		for _, v := range counts {
			best = max(best, v)
		}
		fmt.Println(len(counts), best)
	case "json":
		type item struct {
			ID    int     `json:"id"`
			Name  string  `json:"name"`
			Price float64 `json:"price"`
			Tags  [2]any  `json:"tags"`
		}
		rows := make([]item, 100000)
		for i := range rows {
			rows[i] = item{i, "item " + strconv.Itoa(i), float64(i%1000) / 4, [2]any{"a", i%2 == 0}}
		}
		data, err := json.Marshal(rows)
		if err != nil {
			panic(err)
		}
		var decoded []item
		if err = json.Unmarshal(data, &decoded); err != nil {
			panic(err)
		}
		sum := 0
		for _, v := range decoded {
			sum += v.ID
		}
		fmt.Println(len(decoded), sum)
	case "records":
		type account struct {
			id, balance int
			history     []int
		}
		const mod = 1000000007
		acct := account{id: 1, history: make([]int, 0, 1000000)}
		for i := 0; i < 1000000; i++ {
			d := (i*7 + 3) % 1000
			acct.balance = (acct.balance + d) % mod
			acct.history = append(acct.history, d)
		}
		accounts := make([]account, 1000)
		for i := range accounts {
			accounts[i] = account{i, i, make([]int, 0, 200)}
		}
		for i := 0; i < 200000; i++ {
			a := &accounts[i%1000]
			a.balance = (a.balance + i) % mod
			a.history = append(a.history, i%1000)
		}
		accountsSum := 0
		for _, a := range accounts {
			accountsSum = (accountsSum + a.balance + len(a.history)) % mod
		}
		table := make([]int, 1000)
		for i := range table {
			table[i] = i * i % 1000
		}
		lookup := func(i int) int { return table[i%1000] + i%7 }
		grownSum := 0
		for i := 0; i < 1000000; i++ {
			grownSum = (grownSum + lookup(i)) % mod
		}
		folded := 7
		for _, x := range acct.history {
			folded = (folded*31 + (x*3+1)%mod) % mod
		}
		fmt.Println(acct.balance, len(acct.history), accountsSum, folded, grownSum)
	default:
		panic("unknown tuned benchmark")
	}
}
