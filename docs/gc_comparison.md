# Collector comparison: Go, V8, JVM

Research notes behind Cyallo's collector and barrier decisions (see [Collector](./design_note.md#collector-designed-for-moving-built-non-moving-first) in the design note). Gathered November 2026.

## How Go, V8 and the JVM do it

Sources: the [Green Tea blog post](https://go.dev/blog/greenteagc) (Knyszek and Clements, October 2025), the Go [1.25](https://go.dev/doc/go1.25) and [1.26](https://go.dev/doc/go1.26) release notes, V8's [Orinoco](https://v8.dev/blog/trash-talk), [concurrent marking](https://v8.dev/blog/concurrent-marking) and [Oilpan](https://v8.dev/blog/high-performance-cpp-gc) posts (2018–2020), and Oracle's JDK [21 G1](https://docs.oracle.com/en/java/javase/21/gctuning/garbage-first-g1-garbage-collector1.html) and [24 ZGC](https://docs.oracle.com/en/java/javase/24/gctuning/z-garbage-collector.html) guides. Points marked † come from general knowledge and were not re-checked, because the OpenJDK JEP pages couldn't be fetched.

| Collector | Heap | Marking and its barrier | Moving | Stacks |
| --- | --- | --- | --- | --- |
| **Go + Green Tea** (default since Go 1.26) | Size-segregated 8 KiB spans | Concurrent and parallel. Green Tea changes *how marking work is organized*, not the barrier (see below) | No | Many goroutine stacks, which move when they grow |
| **V8** | Young generation (semi-space) + old generation | Old generation: concurrent marking with a Dijkstra-style barrier, then a short final pause that re-scans the roots | Young: parallel copying, stop-the-world. Old: only fragmented pages are evacuated, in parallel during a pause | One JavaScript stack per isolate. C++ objects (Oilpan) use *conservative* stack scanning |
| **JVM G1** (the default) | Equal-sized regions, young and old | Concurrent, snapshot-at-the-beginning (SATB) | Evacuation during stop-the-world pauses | Many threads; handshakes and stack watermarks† |
| **JVM ZGC** (generational only since JDK 24) | Generational | Concurrent | Concurrent relocation, using load barriers and coloured pointers†. Pauses "independent of the heap size", under a millisecond | As G1† |
| **JVM Shenandoah** | Non-generational (Red Hat build); generational experimental elsewhere | Concurrent, SATB | Concurrent compaction (load-reference barrier†) | As G1† |

**Green Tea in detail.** Go's previous mark phase followed pointers object by object, jumping around memory; the blog says the scan loop spent at least 35% of its time stalled on memory. Green Tea queues *pages* (spans) instead of objects. When a page is dequeued, it scans every object in it that is marked "seen" but not yet "scanned", in memory order. The queue is first-in first-out, so a page waits and collects more marked objects before it is scanned. According to the design issue, this applies to small objects, up to 512 bytes. Reported results: 10–40% less GC time, and about 10% more with an AVX-512 scanning kernel on recent x86 (Go 1.26). It is a better *schedule* for the same marking algorithm, so it is independent of which barrier is used.

## What this means for Cyallo

- **The barrier: Go's choice still fits best.** V8's Dijkstra barrier works because an isolate has one JavaScript stack, so its final root re-scan is short. The JVM pairs SATB with thread handshakes and stack watermarks. Cyallo is closest to Go: M:N tasks, many stacks that move, and a non-moving concurrent mark-sweep first. Green Tea didn't change Go's barrier.
- **Heap layout: Go-style spans from the start.** Size-segregated, aligned spans with mark bits kept per span ("seen" and "scanned" for each object). Green Tea-style marking can then be added later as a change to the mark loop alone.
- **Moving later: V8's approach first.** Evacuate only fragmented pages, during a pause. Because objects move only while tasks are stopped, **no read barrier is needed**. Concurrent relocation (ZGC, Shenandoah) needs load barriers in every tier. It can come much later, if ever.
- **Generational later**: V8 keeps old-to-young pointers in per-page remembered sets, and G1 uses a card table (512-byte cards by default) plus per-region remembered sets. Either fits behind the distinct MIR store for `gc` pointers.
- **Native code stays precise.** V8's Oilpan scans C++ stacks conservatively. Cyallo's `HandleScope` decision keeps native code precise, which a moving collector needs anyway.
