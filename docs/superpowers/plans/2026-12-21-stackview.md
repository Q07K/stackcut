# stackview Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 폰에 복사한 폴더의 이미지를 파일 이름 숫자 순서로 이어 100%로 보여 주는 개인용 안드로이드 앱.

**Architecture:** 순수 Kotlin 로직(정렬, 타일 배치)은 JVM 단위 테스트로 고정하고, 안드로이드 쪽은 SAF로 폴더를 읽어 직접 만든 `StackView`가 `BitmapRegionDecoder` 타일을 1:1 픽셀로 그린다. 외부 라이브러리 없음.

**Tech Stack:** Kotlin 1.9.24, AGP 8.5.2, Gradle 8.14.3 wrapper, compileSdk/targetSdk 36, minSdk 26, JUnit 4 (테스트 전용).

**Spec:** `docs/superpowers/specs/2026-12-21-stackview-design.md`

## Global Constraints
- applicationId / namespace: `com.q07k.stackview`, 앱 이름 `stackview`.
- 런타임 의존성 0개. 인터넷 권한 없음. 저장소 권한 없음(SAF만).
- 표시 배율 1 이미지 px = 1 화면 px, 확대·축소 없음.
- 서명 키와 비밀번호는 저장소에 두지 않는다.

## Review Focus
1. 세로 수만 px 이미지 → 메모리 초과 없이 스크롤 (타일 디코딩, 캐시 상한).
2. 이미지 폭이 화면보다 넓음 → 가로 스크롤, 좁음 → 가운데.
3. 숫자 없는 파일·이미지 아닌 파일(.txt 등) 섞임 → 이미지만, 숫자 없는 건 뒤로.
4. 고른 폴더 권한이 사라짐(폴더 삭제/이동) → 다시 고르라는 화면, 크래시 없음.
5. `1화, 2화, 10화` 같은 폴더 이름 → 윈도 탐색기처럼 숫자 크기 순.

---

### Task 1: 프로젝트 뼈대 + 정렬 로직
**Files:** `settings.gradle.kts`, `build.gradle.kts`, `gradle.properties`, `.gitignore`, gradle wrapper, `app/build.gradle.kts`, `app/src/main/AndroidManifest.xml`, `app/src/main/java/com/q07k/stackview/Order.kt`, `app/src/test/java/com/q07k/stackview/OrderTest.kt`

**Produces:**
- `fun naturalCompare(a: String, b: String): Int` — 대소문자 무시, 숫자 구간은 수 크기로 비교.
- `fun <T> sortFolders(items: List<T>, descending: Boolean, name: (T) -> String): List<T>`
- `fun <T> sortImages(items: List<T>, name: (T) -> String): List<T>` — 앞 숫자 구간 값 오름차순, 같으면 naturalCompare; 앞 숫자 없는 것은 뒤에 naturalCompare.

- [ ] 테스트: `sortImages(["010.png","002.png","a.png","000.jpg","001-b.png"])` == `["000.jpg","001-b.png","002.png","010.png","a.png"]`; `sortFolders(["10화","2화","1화"], false)` == `["1화","2화","10화"]`, descending 이면 역순; `naturalCompare("B","a") > 0`.
- [ ] `./gradlew test` 실패 확인 → 구현 → 통과 → 커밋.

### Task 2: 타일 배치 계산
**Files:** `app/src/main/java/com/q07k/stackview/StackLayout.kt`, `app/src/test/java/com/q07k/stackview/StackLayoutTest.kt`

**Produces:**
- `data class Tile(val image: Int, val top: Int, val bottom: Int)` (이미지 안의 행 범위)
- `class StackLayout(widths: IntArray, heights: IntArray, tileRows: Int)`: `val width` (최대 폭), `val height` (높이 합), `fun imageTop(i: Int): Int`, `fun tilesBetween(y0: Int, y1: Int): List<Tile>` (콘텐츠 y 구간과 겹치는 타일).

- [ ] 테스트: 높이 [1000, 300], tileRows 512 → height 1300; `tilesBetween(900, 1100)` == `[Tile(0,512,1000), Tile(1,0,300)]`; `tilesBetween(0,10)` == `[Tile(0,0,512)]`; 빈 목록이면 height 0, tiles 빈 목록.
- [ ] 실패 → 구현(이진 탐색) → 통과 → 커밋.

### Task 3: 폴더 목록 화면
**Files:** `Docs.kt` (SAF 조회), `Prefs.kt`, `MainActivity.kt`, 리소스(아이콘, 문자열)

**Produces:**
- `data class Entry(val name: String, val uri: Uri)`
- `object Docs { fun folders(cr, tree: Uri): List<Entry>; fun images(cr, tree: Uri, folderDocId: String): List<Entry> }` — 이미지 = MIME `image/*`. 실패하면 빈 목록 대신 예외를 올려 화면이 "다시 고르기"를 띄운다.
- `MainActivity`: 상단 [폴더 선택] [이름 ↑/↓], 아래 ListView. 권한 없음/조회 실패 → 안내 문구 + 선택 버튼만.
- [ ] 에뮬레이터에서 테스트 폴더 선택 → 목록·정렬 토글 확인 → 커밋.

### Task 4: 100% 뷰어
**Files:** `StackView.kt`, `ViewerActivity.kt`

- `StackView`: OverScroller + GestureDetector 로 세로/가로 스크롤과 플링. 콘텐츠 폭 = max(뷰 폭, layout.width), 이미지는 콘텐츠 안에서 가운데. 상태바/내비바 인셋만큼 위아래 여백. 타일 512행, `LruCache` 상한 = maxMemory/4, 단일 백그라운드 스레드에서 `BitmapRegionDecoder.decodeRegion`, 디코딩 전엔 회색.
- [ ] 에뮬레이터에서 긴 이미지(예: 1080×20000)와 넓은 이미지(1600폭)로 100% 표시·스크롤 확인 → 커밋.

### Task 5: 서명 빌드 스크립트 + 저장소
**Files:** `app/build.gradle.kts` (release 서명), `release.ps1`, `README.md`
- 키 경로 기본값 `%USERPROFILE%\.android-keys\stackview-upload.p12`, 비밀번호는 환경변수 `STACKVIEW_KS_PASS` (스크립트가 `Read-Host -AsSecureString` 로 받음). 결과: `app/build/outputs/bundle/release/app-release.aab`, `app/build/outputs/apk/release/app-release.apk`.
- [ ] GitHub `Q07K/stackview` 비공개로 만들고 push.
