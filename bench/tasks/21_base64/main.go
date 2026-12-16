package main

import (
	"bufio"
	"encoding/base64"
	"io"
	"os"
)

func main() {
	data, _ := io.ReadAll(os.Stdin)
	s := base64.StdEncoding.EncodeToString(data)
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	for i := 0; i < len(s); i += 76 {
		out.WriteString(s[i:min(i+76, len(s))])
		out.WriteByte('\n')
	}
}
