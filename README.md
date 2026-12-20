# stackview

stackcut으로 만든 이미지를 폰에서 **열자마자 100%(이미지 1px = 화면 1px)** 로 보는 개인용 안드로이드 앱.

## 쓰는 법
1. 폰에 사진 폴더들을 복사한다. 예: `Pictures/웹툰/1화/000.png, 001.png …`
2. 앱에서 **폴더 선택** → 사진 폴더들이 들어 있는 상위 폴더(예: `Pictures/웹툰`) → **이 폴더 사용** → **허용**.
3. 폴더 목록은 이름순이다 (`1화, 2화, 10화`처럼 숫자는 크기 순). **이름 ↑/↓** 로 순서를 뒤집는다.
4. 폴더를 누르면 사진이 파일 이름 앞 숫자(000, 001, …) 순으로 이어져 보인다. 숫자로 시작하지 않는 사진은 맨 뒤, 사진이 아닌 파일은 무시.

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
