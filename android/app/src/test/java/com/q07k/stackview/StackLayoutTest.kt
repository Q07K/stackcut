package com.q07k.stackview

import org.junit.Assert.assertEquals
import org.junit.Test

class StackLayoutTest {
    private val layout = StackLayout(intArrayOf(1080, 900), intArrayOf(1000, 300), tileRows = 512)

    @Test
    fun sizesAddUp() {
        assertEquals(1300, layout.height)
        assertEquals(1080, layout.width)
        assertEquals(0, layout.imageTop(0))
        assertEquals(1000, layout.imageTop(1))
    }

    @Test
    fun tilesAcrossTheJoin() {
        assertEquals(listOf(Tile(0, 512, 1000), Tile(1, 0, 300)), layout.tilesBetween(900, 1100))
    }

    @Test
    fun firstTileOnly() {
        assertEquals(listOf(Tile(0, 0, 512)), layout.tilesBetween(0, 10))
    }

    @Test
    fun outsideTheContent() {
        assertEquals(emptyList<Tile>(), layout.tilesBetween(1300, 2000))
        assertEquals(emptyList<Tile>(), layout.tilesBetween(-50, 0))
    }

    @Test
    fun bandsJoinTouchingTilesOfOneImage() {
        val tiles = setOf(Tile(0, 512, 1000), Tile(1, 0, 512), Tile(0, 0, 512), Tile(1, 1024, 1536))
        assertEquals(
            listOf(
                listOf(Tile(0, 0, 512), Tile(0, 512, 1000)),
                listOf(Tile(1, 0, 512)),
                listOf(Tile(1, 1024, 1536)),
            ),
            bands(tiles) { 2000 },
        )
    }

    @Test
    fun bandsStopAtTheRowLimit() {
        val tiles = (0 until 5).map { Tile(0, it * 512, it * 512 + 512) }
        assertEquals(listOf(3, 2), bands(tiles) { 1536 }.map { it.size })
        // A single tile taller than the limit still gets its own band.
        assertEquals(listOf(1, 1, 1, 1, 1), bands(tiles) { 100 }.map { it.size })
    }

    @Test
    fun emptyFolder() {
        val empty = StackLayout(IntArray(0), IntArray(0), tileRows = 512)
        assertEquals(0, empty.height)
        assertEquals(0, empty.width)
        assertEquals(emptyList<Tile>(), empty.tilesBetween(0, 1000))
    }
}
