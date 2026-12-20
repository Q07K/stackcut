# stackview

stackcut으로 만든 이미지를 폰에서 **열자마자 100%(이미지 1px = 화면 1px)** 로 보는 개인용 안드로이드 앱.

## 쓰는 법
1. 폰에 사진 폴더들을 복사한다.
   - 작품: `Pictures/웹툰/바다의 시간/1화/000.png, 001.png …` (작품 폴더 안에 회차 폴더)
   - 단편: `Pictures/웹툰/비 오는 날/000.png …` (폴더 안에 바로 사진)
2. 앱에서 **폴더 선택** → 작품 폴더들이 들어 있는 상위 폴더(예: `Pictures/웹툰`) → **이 폴더 사용** → **허용**.
3. **서재**: 작품이 표지 3열로 나온다. 이름순이고(`1화, 2화, 10화`처럼 숫자는 크기 순) **이름순 ↑/↓** 로 뒤집는다.
4. 작품을 누르면 회차 목록이 나온다. **첫화 보기**, **N화 이어 보기**, 회차별 읽은 정도가 보인다.
5. 뷰어는 사진을 파일 이름 앞 숫자(000, 001, …) 순으로 이어 100%로 보여 준다. 화면을 누르면 위아래 막대(이전화·목록·다음화)가 나온다. 읽던 자리는 다음에 이어진다.
6. **썸네일 지정**: 서재나 작품 화면에서 표지를 길게 누르고 사진을 고른 뒤, 끌고 확대해 맞추고 저장한다. 지정은 그 폰에만 남는다. 지정하지 않으면 첫 사진의 윗부분이 표지가 된다.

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
