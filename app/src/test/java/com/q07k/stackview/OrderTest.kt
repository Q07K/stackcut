package com.q07k.stackview

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class OrderTest {
    @Test
    fun imagesFollowTheirLeadingNumber() {
        val names = listOf("010.png", "002.png", "a.png", "000.jpg", "001-b.png")
        assertEquals(
            listOf("000.jpg", "001-b.png", "002.png", "010.png", "a.png"),
            sortImages(names) { it },
        )
    }

    @Test
    fun imagesWithoutNumbersGoLastByName() {
        val names = listOf("b.png", "005.png", "A.png")
        assertEquals(listOf("005.png", "A.png", "b.png"), sortImages(names) { it })
    }

    @Test
    fun foldersSortLikeExplorer() {
        val names = listOf("10화", "2화", "1화")
        assertEquals(listOf("1화", "2화", "10화"), sortFolders(names, descending = false) { it })
        assertEquals(listOf("10화", "2화", "1화"), sortFolders(names, descending = true) { it })
    }

    @Test
    fun naturalCompareIgnoresCase() {
        assertTrue(naturalCompare("B", "a") > 0)
        assertTrue(naturalCompare("a2", "a10") < 0)
        assertEquals(0, naturalCompare("abc", "ABC"))
    }
}
