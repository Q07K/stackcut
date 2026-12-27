# stackview

stackcut으로 만든 이미지를 폰에서 **열자마자 100%(이미지 1px = 화면 1px)** 로 보는 개인용 안드로이드 앱.

## 쓰는 법
1. 폰에 작품 폴더들을 복사한다. **사진 한 장이 한 화**다.
   - `Pictures/웹툰/바다의 시간/000.png, 001.png, 002.png …` → 1화, 2화, 3화 …
   - 화 순서는 파일 이름 앞 숫자(000, 001, …) 순이다. 작품 폴더 안의 하위 폴더는 보지 않는다.
   - 이름에 `_`가 있으면 그 뒤가 제목이 되고 화 번호 세기에서 빠진다.
     `000_프롤로그.png, 001.png, 002.png, 003_외전.png, 004.png` → 프롤로그, 1화, 2화, 외전, 3화
2. 앱에서 **폴더 선택** → 작품 폴더들이 들어 있는 상위 폴더(예: `Pictures/웹툰`) → **이 폴더 사용** → **허용**.
   - 서재 제목 옆 **툰 / 소설** 탭은 각자 상위 폴더를 따로 가진다. 탭을 누르고 그 탭의 폴더를 고른다(예: 툰은 `Pictures/웹툰`, 소설은 `Pictures/소설`). 마지막에 본 탭이 다음에도 열린다.
3. **서재**: 작품이 표지 3열로 나온다. 이름순이고(`1권, 2권, 10권`처럼 숫자는 크기 순) **이름순 ↑/↓** 로 뒤집는다.
4. 작품을 누르면 회차 목록이 나온다. **첫화 보기**, **N화 이어 보기**, 회차별 읽은 정도가 보인다. 목록은 **첫화부터 / 최신순**으로 뒤집는다.
5. 뷰어는 그 화의 사진 한 장을 100%로 보여 준다. 화면을 누르면 위아래 막대(이전화·목록·다음화)가 나온다. 아래 막대의 슬라이더를 끌면 그 화의 원하는 자리로 바로 간다. 읽던 자리는 다음에 이어진다.
   - 위 막대의 **폭 맞춤**을 누르면 사진을 화면 폭에 맞춰 키우거나 줄이고, 다시 누르면 100%로 돌아간다. 고른 쪽은 다음 화에도 유지된다.
6. **썸네일 지정**: 서재·작품 화면의 표지나 회차 목록의 썸네일을 길게 누르고 사진을 고른 뒤, 끌고 확대해 맞추고 저장한다. 지정은 그 폰에만 남는다. 지정하지 않으면 작품은 1화, 회차는 그 화 사진의 윗부분이 썸네일이 된다.

## 빌드
- 테스트·디버그 설치: `.\gradlew.bat test assembleDebug` → `app\build\outputs\apk\debug\app-debug.apk`
- Play 업로드용: `.\release.ps1`
  - 업로드 키(`%USERPROFILE%\.android-keys\stackview-upload.p12`)가 없으면 처음에 만든다. 비밀번호는 직접 입력한다.
  - **키 파일과 비밀번호는 따로 백업해 둔다.** (잃어버리면 Play Console에서 업로드 키 재설정을 요청해야 한다)
  - 결과: `app\build\outputs\bundle\release\app-release.aab` (Play), `app\build\outputs\apk\release\app-release.apk` (직접 설치)
- 새 버전을 올릴 때마다 `app/build.gradle.kts`의 `versionCode`를 1 올리고 `versionName`도 바꾼다.

## Play Console 내부 테스트로 배포
1. **앱 만들기**: 이름 `stackview`, 앱, 무료.
2. **테스트 → 내부 테스트 → 테스터**: 이메일 목록을 만들어 두 사람의 Google 계정 이메일을 넣는다.
3. **새 버전 만들기**: Play 앱 서명 사용 → `app-release.aab` 업로드 → 저장 → 검토 → 출시.
4. 테스터 탭의 **참여 링크**를 두 사람이 열어 수락하면 Play 스토어에서 설치할 수 있다.

## GitHub Actions
- `android/` 를 바꾼 푸시·PR마다 테스트와 디버그 APK 빌드를 돌리고, APK를 아티팩트(`stackview-debug-apk`)로 남긴다.
- `android-vX.Y.Z` 태그(예: `android-v0.6.0`, `versionName`과 같아야 한다)를 올리면 업로드 키로 서명한 AAB·APK를 GitHub 릴리스에 붙인다.
  같은 APK로 `android-latest` 릴리스의 [stackview.apk](https://github.com/Q07K/stackcut/releases/download/android-latest/stackview.apk)도 바꾼다. 이 링크는 버전이 올라도 그대로다.
  `PLAY_SERVICE_ACCOUNT_JSON` 시크릿이 있으면 AAB를 Play 내부 테스트 트랙에도 올린다.
- 필요한 저장소 시크릿: `ANDROID_KEYSTORE_BASE64`(업로드 키 p12를 base64로), `ANDROID_KEYSTORE_PASSWORD`, 선택으로 `PLAY_SERVICE_ACCOUNT_JSON`.
- Play API는 앱에 버전이 하나라도 있어야 올릴 수 있어서, 첫 AAB는 Play Console에서 손으로 올린다.
