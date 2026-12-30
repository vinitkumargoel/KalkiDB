// Stands before each server and makes the network bad: proxy <listen:target> ...
// Orders come on standard input: "cut <port> <n>" loses the answer to one command in n and closes that connection, "block <port>" swallows
// what comes for that server (what it sends itself still goes out), "slow <port> <ms>" delays answers, "ok <port>" ends all of it.
package main

import (
	"bufio"
	"encoding/binary"
	"fmt"
	"io"
	"math/rand"
	"net"
	"os"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

type gate struct {
	cut, slow atomic.Int64
	blocked   atomic.Bool
	mu        sync.Mutex
	open      *sync.Cond
}

func (g *gate) wait() {
	g.mu.Lock()
	for g.blocked.Load() {
		g.open.Wait()
	}
	g.mu.Unlock()
}

// whole messages, so that a cut comes after the server has done the command
func pass(g *gate, from, to net.Conn, answers bool) {
	defer from.Close()
	defer to.Close()
	r := bufio.NewReaderSize(from, 1<<16)
	for {
		h, err := r.Peek(4)
		if err != nil {
			return
		}
		n := int64(binary.LittleEndian.Uint32(h))
		g.wait()
		if answers {
			if c := g.cut.Load(); c > 0 && rand.Int63n(c) == 0 {
				return
			}
			if s := g.slow.Load(); s > 0 {
				time.Sleep(time.Duration(rand.Int63n(2*s)) * time.Millisecond)
			}
		}
		if _, err := io.CopyN(to, r, n); err != nil {
			return
		}
	}
}

func main() {
	gates := map[string]*gate{}
	for _, a := range os.Args[1:] {
		x := strings.Split(a, ":")
		g := &gate{}
		g.open = sync.NewCond(&g.mu)
		gates[x[0]] = g
		l, err := net.Listen("tcp", "127.0.0.1:"+x[0])
		if err != nil {
			panic(err)
		}
		go func() {
			for {
				c, err := l.Accept()
				if err != nil {
					return
				}
				go func() {
					g.wait()
					s, err := net.Dial("tcp", "127.0.0.1:"+x[1])
					if err != nil {
						c.(*net.TCPConn).SetLinger(0)
						c.Close()
						return
					}
					go pass(g, c, s, false)
					pass(g, s, c, true)
				}()
			}
		}()
	}
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		var what, port string
		var n int64
		fmt.Sscan(in.Text(), &what, &port, &n)
		g := gates[port]
		if g == nil {
			continue
		}
		switch what {
		case "cut":
			g.cut.Store(n)
		case "slow":
			g.slow.Store(n)
		case "block":
			g.blocked.Store(true)
		case "ok":
			g.slow.Store(0)
			g.mu.Lock()
			g.blocked.Store(false)
			g.open.Broadcast()
			g.mu.Unlock()
		}
	}
}
