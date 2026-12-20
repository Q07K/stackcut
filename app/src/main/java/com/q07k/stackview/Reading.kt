package com.q07k.stackview

import android.content.Context

/** Where each episode was left, which are finished, and which episode of a work was opened last. Kept on this phone. */
class Reading(context: Context) {
    private val p = context.getSharedPreferences("reading", Context.MODE_PRIVATE)

    /** Image row (image px) at the top of the screen when the episode was left; the same at 100% and fitted. */
    fun pos(episode: String): Int = p.getInt("pos:$episode", 0)

    /** How far through the episode, 0..1. */
    fun fraction(episode: String): Float = p.getFloat("frac:$episode", 0f)

    fun done(episode: String): Boolean = fraction(episode) >= DONE

    fun save(episode: String, pos: Int, fraction: Float) {
        val keep = maxOf(fraction, fraction(episode).takeIf { it >= DONE } ?: 0f) // once finished, stays finished
        p.edit().putInt("pos:$episode", pos).putFloat("frac:$episode", keep).apply()
    }

    /** The episode of [work] opened last. */
    fun last(work: String): String? = p.getString("last:$work", null)

    fun opened(work: String, episode: String) {
        p.edit().putString("last:$work", episode).apply()
    }

    companion object {
        const val DONE = 0.98f
    }
}
