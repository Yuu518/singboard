package io.github.Yuu518.singboard

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

internal class TaildropQueue {
    class Ticket {
        private val stopped = AtomicBoolean(false)
        val cancelled get() = stopped.get()
        @Volatile var interrupt: (() -> Unit)? = null

        fun cancel() {
            if (stopped.compareAndSet(false, true)) interrupt?.invoke()
        }
    }

    private val jobs = ConcurrentHashMap<Int, Ticket>()

    fun enqueue(id: Int) = Ticket().also { jobs[id] = it }

    fun cancel(id: Int) {
        jobs[id]?.cancel()
    }

    fun finish(id: Int) {
        jobs.remove(id)
    }

    fun isEmpty() = jobs.isEmpty()

    fun cancelAll() = jobs.values.forEach { it.cancel() }
}
