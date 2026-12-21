package com.q07k.stackview

/** Rows [top, bottom) of image [image], decoded and drawn as one bitmap. */
data class Tile(val image: Int, val top: Int, val bottom: Int)

/**
 * Groups [tiles] into runs that touch (same image, each starting where the last
 * ended), at most [maxRows] rows of that image per run, ordered by image and row.
 * One run is decoded in one call: a PNG region decode inflates every row above
 * the region, so one call for the run costs about what one call per tile costs once.
 */
fun bands(tiles: Collection<Tile>, maxRows: (image: Int) -> Int): List<List<Tile>> {
    val out = ArrayList<MutableList<Tile>>()
    for (t in tiles.sortedWith(compareBy({ it.image }, { it.top }))) {
        val run = out.lastOrNull()
        val first = run?.first()
        if (run != null && first != null && first.image == t.image && run.last().bottom == t.top &&
            t.bottom - first.top <= maxRows(t.image)
        ) {
            run += t
        } else {
            out += mutableListOf(t)
        }
    }
    return out
}

/** Images stacked top to bottom at 1:1, cut into tiles of [tileRows] rows. */
class StackLayout(private val widths: IntArray, private val heights: IntArray, private val tileRows: Int) {
    private val tops = IntArray(heights.size + 1).also { t ->
        for (i in heights.indices) t[i + 1] = t[i] + heights[i]
    }

    val width: Int = widths.maxOrNull() ?: 0
    val height: Int = tops.last()
    val count: Int get() = heights.size

    fun imageTop(i: Int): Int = tops[i]
    fun imageWidth(i: Int): Int = widths[i]

    /** Tiles that overlap content rows [y0, y1). */
    fun tilesBetween(y0: Int, y1: Int): List<Tile> {
        val from = maxOf(y0, 0)
        val to = minOf(y1, height)
        if (from >= to) return emptyList()
        val out = ArrayList<Tile>()
        var i = imageAt(from)
        while (i < heights.size && tops[i] < to) {
            val local0 = maxOf(from - tops[i], 0)
            val local1 = minOf(to - tops[i], heights[i])
            var row = local0 / tileRows * tileRows
            while (row < local1) {
                out += Tile(i, row, minOf(row + tileRows, heights[i]))
                row += tileRows
            }
            i++
        }
        return out
    }

    /** Index of the image that holds content row [y] (0 <= y < height). */
    private fun imageAt(y: Int): Int {
        var lo = 0
        var hi = heights.size - 1
        while (lo < hi) {
            val mid = (lo + hi + 1) / 2
            if (tops[mid] <= y) lo = mid else hi = mid - 1
        }
        return lo
    }
}
