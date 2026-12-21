package com.q07k.stackview

import org.junit.Assert.assertEquals
import org.junit.Test

class EpisodeTitlesTest {
    @Test
    fun plainNamesCountFromOne() {
        assertEquals(listOf("1화", "2화", "3화"), episodeTitles(listOf("000.png", "001.png", "002.png")))
    }

    @Test
    fun textAfterUnderscoreIsTheTitleAndIsNotCounted() {
        assertEquals(
            listOf("프롤로그", "1화", "2화", "외전", "3화"),
            episodeTitles(listOf("000_프롤로그.png", "001.png", "002.png", "003_외전.png", "004.png")),
        )
    }

    @Test
    fun onlyTheFirstUnderscoreSplits() {
        assertEquals(listOf("외전_1"), episodeTitles(listOf("010_외전_1.png")))
    }

    @Test
    fun nothingAfterUnderscoreCountsAsPlain() {
        assertEquals(listOf("1화", "2화"), episodeTitles(listOf("000_.png", "001.png")))
    }
}
