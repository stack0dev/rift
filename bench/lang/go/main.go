package main

import (
	"encoding/json"
	"fmt"
	"math"
	"os"
	"sort"
	"strconv"
	"strings"
)

func fib(n int64) int64 {
	if n < 2 {
		return n
	}
	return fib(n-1) + fib(n-2)
}

type tree struct{ l, r *tree }

func mk(d int) *tree {
	if d == 0 {
		return nil
	}
	return &tree{mk(d - 1), mk(d - 1)}
}

func chk(t *tree) int {
	if t == nil {
		return 1
	}
	return 1 + chk(t.l) + chk(t.r)
}

type account struct {
	id, balance int
	history     []int
}

func main() {
	switch os.Args[1] {
	case "fib":
		fmt.Println(fib(32))
	case "loop":
		var total int64
		for i := int64(0); i < 100000000; i++ {
			total = (total + i*7) % 1000000007
		}
		fmt.Println(total)
	case "sieve":
		n := 5000000
		c := make([]bool, 0)
		for i := 0; i <= n; i++ {
			c = append(c, false)
		}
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
	case "wordfreq":
		syl := []string{"ka", "lo", "mi", "ne", "su", "ta", "ri", "po"}
		parts := make([]string, 0)
		seed := int64(12345)
		for i := 0; i < 1000000; i++ {
			seed = seed * 48271 % 2147483647
			parts = append(parts, syl[seed%8]+syl[(seed/8)%8]+syl[(seed/64)%8])
		}
		text := strings.Join(parts, " ")
		counts := map[string]int{}
		for _, w := range strings.Split(text, " ") {
			counts[w]++
		}
		best := 0
		for _, v := range counts {
			if v > best {
				best = v
			}
		}
		fmt.Println(len(counts), best)
	case "sort":
		xs := make([]int64, 0)
		seed := int64(42)
		for i := 0; i < 1000000; i++ {
			seed = seed * 48271 % 2147483647
			xs = append(xs, seed%1000000)
		}
		sort.Slice(xs, func(a, b int) bool { return xs[a] < xs[b] })
		var check int64
		for j := 0; j < 1000000; j += 1000 {
			check = (check*31 + xs[j]) % 1000000007
		}
		fmt.Println(xs[0], xs[999999], check)
	case "json":
		items := make([]map[string]any, 0)
		for i := 0; i < 100000; i++ {
			items = append(items, map[string]any{"id": i, "name": "item " + strconv.Itoa(i), "price": float64(i%1000) / 4, "tags": []any{"a", i%2 == 0}})
		}
		text, _ := json.Marshal(items)
		var parsed []map[string]any
		json.Unmarshal(text, &parsed)
		total, count := 0, 0
		for _, it := range parsed {
			count++
			total += int(it["id"].(float64))
		}
		fmt.Println(count, total)
	case "strings":
		var b strings.Builder
		for i := 0; i < 1000000; i++ {
			b.WriteString("line " + strconv.Itoa(i) + ";")
		}
		text := b.String()
		found := 0
		for j := 0; j < 1000; j++ {
			if strings.Contains(text, "line "+strconv.Itoa(j*997)+";") {
				found++
			}
		}
		upper := strings.ToUpper(text[:1000])
		fmt.Println(len(text), found, upper[:6])
	case "trees":
		long := mk(16)
		total := 0
		for d := 4; d <= 16; d += 4 {
			for i := 0; i < 64; i++ {
				total += chk(mk(d))
			}
		}
		fmt.Println(total, chk(long))
	case "nbody":
		pi := 3.141592653589793
		solar := 4 * pi * pi
		days := 365.24
		b := [][7]float64{
			{0, 0, 0, 0, 0, 0, solar},
			{4.84143144246472090, -1.16032004402742839, -0.103622044471123109, 0.00166007664274403694 * days, 0.00769901118419740425 * days, -0.0000690460016972063023 * days, 0.000954791938424326609 * solar},
			{8.34336671824457987, 4.12479856412430479, -0.403523417114321381, -0.00276742510726862411 * days, 0.00499852801234917238 * days, 0.0000230417297573763929 * days, 0.000285885980666130812 * solar},
			{12.8943695621391310, -15.1111514016986312, -0.223307578892655734, 0.00296460137564761618 * days, 0.00237847173959480950 * days, -0.0000296589568540237556 * days, 0.0000436624404335156298 * solar},
			{15.3796971148509165, -25.9193146099879641, 0.179258772950371181, 0.00268067772490389322 * days, 0.00162824170038242295 * days, -0.0000951592254519715870 * days, 0.0000515138902046611451 * solar},
		}
		for s := 0; s < 200000; s++ {
			for i := 0; i < 5; i++ {
				for j := i + 1; j < 5; j++ {
					dx, dy, dz := b[i][0]-b[j][0], b[i][1]-b[j][1], b[i][2]-b[j][2]
					d2 := dx*dx + dy*dy + dz*dz
					mag := 0.01 / (d2 * math.Sqrt(d2))
					b[i][3] -= dx * b[j][6] * mag
					b[i][4] -= dy * b[j][6] * mag
					b[i][5] -= dz * b[j][6] * mag
					b[j][3] += dx * b[i][6] * mag
					b[j][4] += dy * b[i][6] * mag
					b[j][5] += dz * b[i][6] * mag
				}
			}
			for k := range b {
				b[k][0] += 0.01 * b[k][3]
				b[k][1] += 0.01 * b[k][4]
				b[k][2] += 0.01 * b[k][5]
			}
		}
		e := 0.0
		for i := 0; i < 5; i++ {
			e += 0.5 * b[i][6] * (b[i][3]*b[i][3] + b[i][4]*b[i][4] + b[i][5]*b[i][5])
			for j := i + 1; j < 5; j++ {
				dx, dy, dz := b[i][0]-b[j][0], b[i][1]-b[j][1], b[i][2]-b[j][2]
				e -= b[i][6] * b[j][6] / math.Sqrt(dx*dx+dy*dy+dz*dz)
			}
		}
		fmt.Printf("%.9f\n", e)
	case "records":
		const mod = 1000000007
		acct := &account{id: 1}
		for i := 0; i < 1000000; i++ {
			d := (i*7 + 3) % 1000
			acct.balance = (acct.balance + d) % mod
			acct.history = append(acct.history, d)
		}
		accounts := make([]*account, 1000)
		for i := range accounts {
			accounts[i] = &account{id: i, balance: i}
		}
		for i := 0; i < 200000; i++ {
			a := accounts[i%1000]
			a.balance = (a.balance + i) % mod
			a.history = append(a.history, i%1000)
		}
		accountsSum := 0
		for _, a := range accounts {
			accountsSum = (accountsSum + a.balance + len(a.history)) % mod
		}
		table := make([]int, 1000)
		for x := range table {
			table[x] = x * x % 1000
		}
		lookup := func(i int) int { return table[i%1000] + i%7 }
		var grown []int
		for i := 0; i < 1000000; i++ {
			grown = append(grown, lookup(i))
		}
		grownSum := 0
		for _, x := range grown {
			grownSum = (grownSum + x) % mod
		}
		var scaled []int
		for _, x := range acct.history {
			scaled = append(scaled, (x*3+1)%mod)
		}
		folded := 7
		for _, x := range scaled {
			folded = (folded*31 + x) % mod
		}
		fmt.Println(acct.balance, len(acct.history), accountsSum, folded, grownSum)
	}
}
