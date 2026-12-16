package main

import (
	"bufio"
	"container/heap"
	"fmt"
	"os"
)

type edge struct{ to, w int }
type item struct{ d, v int }
type pq []item

func (q pq) Len() int            { return len(q) }
func (q pq) Less(i, j int) bool  { return q[i].d < q[j].d }
func (q pq) Swap(i, j int)       { q[i], q[j] = q[j], q[i] }
func (q *pq) Push(x interface{}) { *q = append(*q, x.(item)) }
func (q *pq) Pop() interface{} {
	old := *q
	it := old[len(old)-1]
	*q = old[:len(old)-1]
	return it
}

func main() {
	in := bufio.NewReader(os.Stdin)
	var n, m int
	fmt.Fscan(in, &n, &m)
	adj := make([][]edge, n)
	for i := 0; i < m; i++ {
		var u, v, w int
		fmt.Fscan(in, &u, &v, &w)
		adj[u] = append(adj[u], edge{v, w})
		adj[v] = append(adj[v], edge{u, w})
	}
	dist := make([]int, n)
	for i := range dist {
		dist[i] = -1
	}
	dist[0] = 0
	q := &pq{{0, 0}}
	for q.Len() > 0 {
		it := heap.Pop(q).(item)
		if it.d > dist[it.v] {
			continue
		}
		for _, e := range adj[it.v] {
			nd := it.d + e.w
			if dist[e.to] == -1 || nd < dist[e.to] {
				dist[e.to] = nd
				heap.Push(q, item{nd, e.to})
			}
		}
	}
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	total := 0
	for _, d := range dist {
		if d == -1 {
			fmt.Fprintln(out, "INF")
		} else {
			fmt.Fprintln(out, d)
			total += d
		}
	}
	fmt.Fprintln(out, "total", total)
}
