package io.github.Yuu518.singboard

fun main() {
    val queue = TaildropQueue()
    val a = queue.enqueue(1)
    val b = queue.enqueue(2)
    var interruptions = 0
    a.interrupt = { interruptions++ }
    queue.cancel(2)
    check(b.cancelled && !a.cancelled && interruptions == 0)
    queue.finish(1)
    check(!queue.isEmpty())
    queue.finish(2)
    check(queue.isEmpty())
    val c = queue.enqueue(3)
    c.interrupt = { interruptions++ }
    queue.cancel(1)
    check(!c.cancelled)
    queue.cancel(3)
    queue.cancel(3)
    check(c.cancelled && interruptions == 1)
    queue.finish(3)
    check(queue.isEmpty())
}
