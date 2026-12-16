package main

import (
	"bufio"
	"fmt"
	"io"
	"os"
)

func main() {
	data, _ := io.ReadAll(os.Stdin)
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	for off := 0; off < len(data); off += 16 {
		fmt.Fprintf(out, "%08x", off)
		for i := off; i < off+16; i++ {
			if i < len(data) {
				fmt.Fprintf(out, " %02x", data[i])
			} else {
				out.WriteString("   ")
			}
		}
		out.WriteString("  |")
		for _, c := range data[off:min(off+16, len(data))] {
			if c < 32 || c > 126 {
				c = '.'
			}
			out.WriteByte(c)
		}
		out.WriteString("|\n")
	}
	fmt.Fprintf(out, "%08x\n", len(data))
}
