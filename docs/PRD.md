# rabbit PRD (기초 초안)

> 초안 v0.2 · 2026-12-30. "rabbit"은 폴더 이름에서 따온 가칭이다.
> 이 문서는 무엇을 왜 만드는지와 v1의 경계를 정한다. 화면 구조는 `IA.md`에 있다. UI는 주인의 ultima 디자인 시스템(`ultima-egui`, `ultima-tokens`)을 따른다. 화면 시안은 따로 만들고 주인의 승인을 받는다. **정해진 UI 방향: 촘촘하게, 색은 아주 적게, 테두리도 적게. 보내기는 아이콘만 둔다. 입력창은 다른 요소보다 세로 공간을 넉넉히 준다.** ultima 토큰 안에서 면의 밝기 차이로 구분하고 선은 꼭 필요한 곳에만 쓴다.
> 주인이 정한 것: Claude Code는 주인의 구독 로그인을 쓴다 / 서버는 Mac에 먼저 둔다 / Ollama Cloud는 OpenCode를 거친다 / 앱은 순수 Rust(egui)로 만든다 / 디자인 먼저 단계를 넣되 화면 작업만 잠그고, 건너뛰기 버튼을 둔다 / 시안은 Figma에서 그린다(6.5).

## 1. 문제와 목표

- **문제**: 주인은 Claude Code에서 `/tweak`, `/deck`을 직접 입력해 세션의 성격을 정한다. 세션마다 다시 입력해야 하고, 지금 어느 모드로 돌고 있는지 화면에 보이지 않는다. 다른 하네스(OpenCode, Codex)나 다른 기기(폰)로 가면 이 방식이 끊긴다.
- **목표**: 여러 코딩 에이전트를 GUI 하나에서 다룬다. 모드는 탭 하나로 바꾸고, 실제로 적용된 모드가 항상 보이게 한다. 어느 기기에서 열든 같은 세션이 이어진다.
- **성공 기준**: (1) 일주일 동안 새 작업을 터미널이 아니라 rabbit에서 시작한다. (2) 모드를 잘못 알고 일한 경우가 0건이다. (3) 폰에서 승인 요청에 응답할 수 있다.

## 2. 사용자와 핵심 시나리오

사용자는 주인 한 명뿐이다. 계정, 팀, 결제는 없다.

- **S1 작은 일**: 새 세션을 열면 기본이 tweak이다. 요청하고, diff를 확인하고, 끝낸다.
- **S2 긴 일**: 세션에서 Tab을 눌러 deck으로 바꾸고 며칠 이어 간다. 서브에이전트의 진행을 타임라인에서 본다.
- **S3 밖에서**: 폰으로 집 Mac의 세션에 붙어 승인 요청에 답하고 진행을 확인한다.
- **S4 하네스 바꾸기**: 같은 프로젝트에서 OpenCode와 Ollama Cloud 모델로 새 세션을 연다. 모드는 똑같이 tweak으로 시작한다.
- **S5 스킬 고르기**: 입력창에서 설치된 Claude 스킬을 하나 골라 그 메시지에 붙여 보낸다.
- **S6 디자인 먼저**: 새 화면을 요청하면 세션이 "시안" 단계로 들어간다. 에이전트가 Figma에 시안을 그리고, 주인은 앱에서 미리보기와 Figma 링크를 보고 승인한다. 승인해야 구현이 시작된다.

## 3. 범위

**v1에 넣는 것**: 세션 GUI, 모드 탭(tweak/deck), 스킬 선택, 연결 4종(Claude Code, OpenCode, Codex, Ollama Cloud), 도구 승인, diff, 터미널, 원격 접속(페어링과 Tailscale), macOS 네이티브 클라이언트, 웹(wasm) 클라이언트, 모바일.

**하지 않는 것**
- T3 Code 포크나 코드 복사. 구조만 참고하고 처음부터 만든다.
- 여러 사용자, 계정, 공유, 결제, 호스팅 릴레이.
- 모드 스킬의 사본을 보관하거나 앱 안에서 편집하는 기능. 프롬프트 편집기는 "나중" 후보로만 둔다.
- 자체 에이전트 루프. Ollama Cloud도 하네스를 거쳐서 쓴다. 하네스(`claude`, `opencode`, `codex`)는 외부 프로세스로 그대로 둔다.
- TypeScript, Electron, 웹뷰, PWA 셸. ultima의 React/CSS 쪽은 쓰지 않는다.
- 공개 배포, 플러그인 마켓, 시각 디자인 확정(별도 승인).

## 4. 기능 요구사항

P0는 M1(처음 쓰기 시작할 때), P1은 M2–M3, P2는 그 이후다.

| ID | 요구사항 | 우선 | 수락 기준 |
|---|---|---|---|
| FR-01 | 서버 머신의 폴더를 프로젝트로 등록한다. 처음 등록할 때 폴더를 신뢰하는지 확인받는다 | P0 | 등록한 프로젝트가 서버를 재시작한 뒤에도 목록에 남는다 |
| FR-02 | 하네스 점검: 설치 여부, 버전, 로그인 상태를 표시한다 | P0 | `claude`가 로그아웃 상태이면 세션을 만들기 전에 "터미널에서 로그인하세요"가 뜬다 |
| FR-00 | macOS 네이티브 클라이언트(eframe + ultima-egui)에서 한글을 입력한다 | P0 | S1 문장 세트(8.4)를 빠지거나 겹치는 글자 없이 입력하고 보낼 수 있다 |
| FR-03 | 하네스와 모델을 골라 세션을 만들고, 목록에서 다시 연다 | P0 | 서버를 재시작한 뒤 세션을 열어 메시지를 보내면 같은 하네스 세션으로 이어진다(Claude Code는 `--resume`) |
| FR-04 | 텍스트, 도구 호출, 결과를 실시간 타임라인으로 보여 준다. 마크다운을 렌더링하고, 글을 선택해 복사할 수 있다 | P0 | 도구 호출이 끝나기 전에 "진행 중"으로 표시된다. 항목이 수천 개인 세션에서도 스크롤이 끊기지 않는다(S2 기준) |
| FR-05 | 새 세션의 모드 기본값은 tweak이다 | P0 | 새 세션 첫 턴의 전달 기록에 tweak `SKILL.md`의 경로와 해시가 남는다 |
| FR-06 | 모드 탭을 전환한다. 입력창에서 Tab 키(설정에서 바꿀 수 있음), 또는 탭 컨트롤을 누른다 | P0 | Tab 한 번으로 tweak과 deck이 바뀌고, 모바일에서는 탭을 눌러 바뀐다. 한글 조합 중의 Tab과 Enter는 조합만 확정한다. 전환은 6.2를 따른다 |
| FR-07 | 실제로 적용된 모드를 표시한다 | P0 | 선택한 모드가 아직 적용되지 않았으면 "대기"가 보이고, 다음 턴이 시작되면 "적용됨"으로 바뀐다(6.3) |
| FR-08 | 모드의 원본은 하나만 둔다. 적용할 때마다 정본 `SKILL.md`를 읽고 사본은 저장하지 않는다 | P0 | 앱 데이터에 SKILL.md 본문이 없다. 원본을 고치면 다음 적용에 반영된다. 원본이 없으면 전송을 막고 오류를 보여 준다 |
| FR-09 | 스킬 목록을 보여 주고 메시지에 붙인다 | P0 (Claude Code), P1 (그 밖) | 입력창의 스킬 선택기에 서버 머신의 사용자·프로젝트·플러그인 스킬이 뜨고, 고른 스킬이 그 메시지에서 실행된다(6.4) |
| FR-10 | 도구 승인 요청을 보여 주고 허용이나 거부를 받는다 | P0 | 승인을 기다리는 세션이 목록에 표시되고, 다른 기기에서 허용하면 턴이 이어진다 |
| FR-11 | 진행 중인 턴을 중단한다 | P0 | 중단하고 3초 안에 상태가 "멈춤"이 된다 |
| FR-12 | 세션이 바꾼 파일의 diff 창 | P1 | 턴이 끝나면 바뀐 파일 목록과 줄 단위 diff가 보인다 |
| FR-13 | 프로젝트 폴더에서 여는 터미널 | P1 | 원격 클라이언트에서 실행한 명령의 결과가 보인다 |
| FR-14 | 서브에이전트 타임라인 | P1 | deck 세션에서 서브에이전트마다 묶여 진행과 완료가 보인다(Claude Code의 `parent_tool_use_id`) |
| FR-15 | 원격 접속: 페어링 링크/QR, 기기별 토큰, 취소 | P1 | 새 기기가 일회용 링크로 연결되고, 취소한 기기의 다음 요청은 401을 받는다 |
| FR-16 | OpenCode 연결 | P1 | OpenCode 세션에서 FR-03–11이 동작한다 |
| FR-17 | Ollama Cloud 모델(OpenCode의 공급자로 붙인다) | P1 | OpenCode 세션에서 Ollama Cloud 모델을 골라 돌릴 수 있다 |
| FR-18 | 웹 클라이언트: 같은 egui 코드를 wasm으로 빌드하고 rabbitd가 내준다 | P1 | Tailscale HTTPS로 폰 브라우저에서 열어 세션 목록 확인, 승인, 짧은 한글 메시지 전송까지 할 수 있다 |
| FR-19 | Codex 연결 | P2 | codex를 설치하면 FR-03–11이 동작한다 |
| FR-20 | worktree 세션, SSH 환경, 다른 머신으로 이어 가기 | P2 | 세션을 새 worktree에서 시작할 수 있다. 원격 머신에 rabbitd를 설치해 환경으로 추가할 수 있다 |
| FR-21 | 네이티브 모바일 앱(iOS/Android, egui) | P2 | S1과 S4를 통과한 경우에만 만든다. 폰에서 FR-18과 같은 일을 할 수 있다 |
| FR-22 | 디자인 단계: 세션마다 없음 → 시안 → 승인 대기 → 구현. 모드와 따로 움직인다 | P0 | 단계가 모드 탭 옆에 보이고, tweak과 deck을 오가도 단계가 바뀌지 않는다 |
| FR-23 | 디자인이 필요한지 판단한다: 에이전트가 선언하거나, 화면 파일 패턴에 편집이 닿거나, 주인이 직접 켠다 | P0 | 단계가 "없음"일 때 프로젝트의 화면 패턴(예: `src/ui/**`)에 편집을 시도하면 거부되고 "시안부터 / 건너뛰기" 카드가 뜬다. 패턴 밖의 편집은 막지 않는다 |
| FR-24 | 시안 단계에서 잠근다: 미리보기 폴더 밖을 바꾸는 파일 편집 도구는 rabbitd가 거부한다. 셸 명령은 단계 표시가 붙은 승인 카드로 보낸다. Figma 쓰기(MCP)는 이 잠금 밖이다(6.5) | P0 (Claude Code), P1 (OpenCode), P2 (Codex) | 시안 단계에서 `src/` 편집은 거부되고 사유가 에이전트에게 간다. `.rabbit/mockups/` 안의 쓰기는 통과한다. 턴이 끝났을 때 시안 폴더 밖 파일이 바뀌어 있으면 "위반" 배너가 뜬다 |
| FR-25 | 시안을 검토한다: Figma에서 내보낸 미리보기 이미지와 Figma 노드 링크를 보여 주고 승인 / 수정 요청 / 건너뛰기를 받는다 | P0 | 에이전트가 `design_submit`(노드 링크, 미리보기)을 부르면 검토 카드가 뜨고, 링크를 누르면 Figma에서 그 노드가 열린다. 승인하면 다음 편집부터 허용된다. 건너뛰기는 예외 사유 다섯 가지 중 하나를 골라야 하고 타임라인에 남는다 |
| FR-26 | Figma 연결을 확인한다. 연결되지 않았으면 주인이 할 일을 보여 주고, 이미지 시안으로 몰래 대신하지 않는다 | P0 | 브리지를 끈 채 시안 단계를 시작하면 "Figma 연결 안 됨" 카드에 할 일(Figma 앱 열기, 브리지 플러그인 실행, 대상 파일 열기)과 [다시 확인]이 뜨고, 에이전트는 시안을 만들지 않고 기다린다 |
| FR-27 | 디자인 작업마다 Figma에 새 섹션을 만들고, 이미 있는 노드는 건드리지 않는다 | P0 | 두 번째 작업을 끝낸 뒤 첫 섹션이 Figma 버전 기록에서 바뀌지 않았다. 새 섹션 이름은 `rabbit · <세션> · <작업> · v<n>` 규칙을 따른다 |
| FR-28 | 보내기 버튼 옆에서 모델을 고른다. 세션 도중에도 바꿀 수 있고, 다음 턴부터 적용된다(주인 결정) | P0 | 턴이 진행 중일 때 모델을 바꾸면 "다음 턴부터"가 표시되고, 다음 턴이 시작되면 실제로 쓴 모델(하네스가 보고한 값)로 표시가 바뀐다. Claude Code는 `system/init`의 모델 값으로 확인한다 |

## 5. 구조

```
[rabbit 클라이언트: eframe + ultima-egui]           macOS 네이티브 앱 / 웹(wasm, 폰 브라우저 포함)
        │  WebSocket(밖에서는 Tailscale HTTPS), 기기 토큰, 공용 타입 crate(serde, wasm 호환)
[rabbitd: Rust 데몬(tokio) @ 주인의 Mac]
  ├─ 세션 저장소(SQLite)
  ├─ 모드·스킬 리졸버(SKILL.md를 그 자리에서 읽는다)
  ├─ 하네스 어댑터: claude(자식 프로세스, stream-json) | opencode(ACP, `agent-client-protocol` crate) | codex(stdio JSON-RPC)
  ├─ 터미널: `portable-pty`(pty) + `alacritty_terminal`(화면 상태)
  ├─ git/diff(git CLI의 출력을 파싱)
  └─ 페어링, 토큰, wasm 클라이언트 정적 파일 제공
외부 프로세스: claude · opencode(+ Ollama Cloud) · codex
```

crate 구성(제안): `rabbit-proto`(공용 타입) / `rabbitd`(데몬, 어댑터) / `rabbit-ui`(egui 화면, ultima-egui 사용) / `rabbit-app`(네이티브·wasm 진입점). egui 버전은 ultima-egui와 같은 0.37로 고정한다.

T3 Code에서 가져온 원칙이다. 데몬이 하네스 프로세스, 파일, git, 상태를 소유하고 클라이언트는 리모컨 역할만 한다. 그래서 macOS 앱을 닫아도 세션은 계속 돈다. 하네스마다 다른 점은 어댑터 안에 가둔다. UI는 하네스 이름이 아니라 능력(교체형 모드 전달, 승인, 서브에이전트 이벤트 등)을 보고 분기한다.

| 연결 | 방식 | 인증 | 모드 전달(추천) | 스킬 | 저하 |
|---|---|---|---|---|---|
| Claude Code | 설치된 `claude`를 `-p --input-format stream-json --output-format stream-json`으로 실행하고 `--resume`으로 잇는다. `--bare`는 쓰지 않는다(스킬과 구독 로그인이 꺼진다) | 주인의 구독 로그인(결정됨). 주인이 `claude`에서 직접 로그인하고, 앱은 토큰을 읽지도 저장하지도 않는다 | 교체형: `--append-system-prompt-file`에 정본 경로를 넘기고 `--system-prompt-snapshot off`를 항상 붙인다. 전환할 때는 턴 사이에 `--resume`과 새 파일로 프로세스를 다시 띄운다(S3 확인: 이 옵션이 없으면 resume한 세션이 예전 프롬프트를 유지한다). 승인과 AskUserQuestion은 `--permission-prompt-tool stdio`의 `can_use_tool`로 받고, 답은 `updatedInput.answers`로 보낸다 | 네이티브: 메시지 앞에 `/스킬명`. 목록은 `system/init`에서 받는다 | 없음(기준) |
| OpenCode | `opencode acp`(ACP v1)를 `agent-client-protocol` crate로 몬다. 부족하면 HTTP 서버 API를 쓴다 | OpenCode 자체 설정. 탐침(2.4.3): `initialize`, `session/new` 동작, 모드 build/plan, Ollama Cloud 모델 32개가 이미 보이고 사용 가능한 명령에 deck/tweak이 있다 | 누적형: ACP 명령 `/tweak`, `/deck`으로 부른다. 안 되면 그 메시지에 본문을 넣는다(그때 읽는다) | 네이티브: `~/.claude/skills`와 `.claude/skills`를 읽는다. `@스킬ID`로 불러온다 | AskUserQuestion, SendMessage, 모델을 지정한 서브에이전트가 없다 |
| Codex | `codex app-server`, stdio JSON-RPC | ChatGPT 로그인 또는 API 키. 토큰은 Codex가 관리한다 | `turn/start`의 `developer_instructions`로 넘긴다. 유지되는지 확인하기 전까지는 턴마다 넘긴다 | `~/.claude/skills`를 읽지 않는다(`~/.agents/skills`, 심링크는 따라간다). 앱이 본문을 넣어 준다 | OpenCode와 같다. 아직 설치되지 않았다 |
| Ollama Cloud | 하네스가 아니라 모델 공급자다. OpenCode에 공급자로 붙인다(결정됨) | `OLLAMA_API_KEY` | 쓰는 하네스를 따른다 | 하네스를 따른다 | `tool_choice`, 프롬프트 캐싱, 토큰 계산이 없다. 도구 사용 신뢰도가 확인되지 않아 "실험"으로 표시한다 |

## 6. 모드 시스템과 디자인 단계

### 6.1 하네스별 전달

모드는 정본 `SKILL.md` 하나다(tweak, deck). 앱은 서버 머신 기준 경로만 안다(기본값 `~/.claude/skills/<모드>/SKILL.md`). 적용할 때마다 파일을 읽고 frontmatter를 떼어 낸 뒤 해시를 기록한다. 전달 방식은 두 가지다.
- **교체형**: 모드가 시스템 지시 자리에 들어간다. 다른 모드로 바꾸면 이전 지시가 컨텍스트에서 빠진다. Claude Code가 여기에 해당하고, Codex도 확인되면 여기에 넣는다.
- **누적형**: 모드 본문이 대화 메시지에 들어간다. 바꾼 뒤에도 이전 본문이 대화에 남는다. OpenCode와, 교체형이 안 되는 경우가 여기에 해당한다.

Claude Code에서 `/tweak` 메시지 대신 시스템 프롬프트를 추천하는 이유는 세 가지다. (1) 메시지 앞의 `/` 자리를 스킬 선택(6.4)에 남겨 둔다. (2) 전환할 때 이전 모드가 깨끗이 빠진다. (3) 두 스킬은 "수동 전용"인데, 그 취지(주인이 고른다)는 탭 선택이 대신한다. 대가도 있다. 스킬 문장이 "이 메시지부터"로 쓰여 있어 시스템 프롬프트 위치와 맞지 않는다. 교체 자체는 S3에서 확인했다. 문장 위치가 행동에 주는 영향은 M1에서 쓰면서 본다.
- 짝 스킬(faster, des, clarify-intent 등): Claude Code는 bare가 아닌 모드로 돌기 때문에 평소처럼 로드한다. OpenCode는 `~/.claude/skills`를 읽어서 모델이 부를 수 있는 스킬은 대부분 쓸 수 있다. Codex는 이 스킬들을 못 읽으므로 이름만 언급된 상태가 된다.
- 다른 하네스에서 떨어지는 기능: 모델 등급을 지정하는 서브에이전트(deck의 haiku/sonnet/opus 규칙), AskUserQuestion(텍스트 질문으로 대신한다), SendMessage, 백그라운드 완료 알림. 상태 배지에 "부분"으로 표시하고, 세부 목록을 상세 화면에 보여 준다.

### 6.2 탭 전환의 의미

- 탭 상태는 세션마다 따로 갖는다. 새 세션은 tweak으로 시작한다.
- 전환은 **다음 턴부터** 적용된다. 진행 중인 턴은 건드리지 않고 중단도 하지 않는다. 지금 바로 바꾸고 싶으면 주인이 직접 중단(FR-11)한다.
- 적용되기 전에 다시 바꾸면 마지막 선택만 남는다. 다시 원래 모드로 돌아오면 아무 일도 일어나지 않는다.
- 교체형: 다음 턴 직전에 하네스 세션을 새 모드로 다시 띄운다(resume). 그다음 사용자 메시지 앞에 앱이 쓰는 한 줄을 붙인다: "[rabbit] 모드가 deck으로 바뀌었다. 이전 모드의 지시는 더 이상 유효하지 않다." 이 문장은 스킬 본문이 아니다.
- 누적형: 다음 메시지에 새 모드 본문과 같은 한 줄을 붙인다. 이전 본문은 대화에 남아 있으므로 배지를 "적용됨·누적"으로 표시한다.
- 컨텍스트 압축이 일어난 경우, 교체형은 영향이 없다. 누적형은 압축 이벤트를 감지하면 다음 턴에 본문을 다시 넣는다.
- 타임라인에는 전환 구분선을 남긴다(모드, 전달 방식, 적용된 턴).

### 6.3 무엇이 실제로 적용됐는지 보이기

- 판단의 근거는 클라이언트의 탭 상태가 아니다. 서버가 하네스에 실제로 보낸 전달 기록(턴, 모드, 해시, 방식)이다.
- 탭 옆 배지는 다섯 가지다: **적용됨** / **적용됨·누적** / **대기**(다음 턴부터) / **부분**(일부 기능 빠짐) / **실패**(원본 없음, 하네스 재시작 실패). 실패이면 전송을 막는다.
- 배지를 누르면 상세가 열린다: 정본 경로, 해시, 원본 수정 시각, 적용된 턴, 전달 방식, 빠진 기능 목록.

### 6.4 Claude 스킬 선택

- **찾기**: 서버가 환경 머신에서 찾는다. Claude Code 세션은 `system/init`이 주는 목록을 그대로 쓴다(S3 확인: 플러그인 스킬과 슬래시 명령 포함). 세션을 열기 전에는 `~/.claude/skills`와 `<프로젝트>/.claude/skills`를 훑어서 미리 보여 준다. 이름과 설명만 캐시하고 본문은 복사하지 않는다.
- **위치**: 입력창의 스킬 버튼, 또는 `/` 자동완성. tweak과 deck은 모드이므로 목록에서 뺀다.
- **의미**: 메시지 단위로 붙고, v1에서는 메시지당 하나다. 보낸 메시지에 칩으로 남는다. 세션 전체에 고정하는 기능은 나중에 한다.
- **수동 전용(`disable-model-invocation`) 스킬**: 목록에 "수동"으로 표시한다. 주인이 고른 것은 사용자가 직접 부른 것으로 다룬다. Claude Code의 `/이름`, OpenCode의 `@ID`가 이 경우에 해당한다(OpenCode는 이런 스킬을 모델 목록에서만 숨긴다). 모델이 스스로 부르지 못하는 점은 그대로다.
- **하네스별**: Claude Code는 네이티브로 동작한다. OpenCode도 네이티브다(`@스킬ID`). Codex는 앱이 그 메시지에 본문을 넣어 준다. 스킬의 scripts나 references 경로가 깨질 수 있어 "부분"으로 표시한다. Ollama Cloud는 쓰는 하네스를 따른다. Claude 전용 도구에 기대는 스킬은 다른 하네스에서 "부분"으로 표시한다.

### 6.5 디자인 먼저 단계 (주인 결정: 화면 작업만 잠그고, 건너뛰기 버튼을 둔다)

두 모드 스킬의 "디자인이 먼저다"를 앱이 강제하는 장치다. 모드와 따로 움직이고, 모든 하네스에 똑같이 적용된다.
- **언제 걸리나**: 화면이 새로 생기거나 모양·흐름이 바뀌는 일만 해당한다. 판단은 세 가지 길로 한다. (1) 에이전트가 선언한다: Claude Code는 rabbitd가 주는 MCP 도구 `design_gate`를 부르고, 다른 하네스는 약속한 한 줄 표지를 쓴다. (2) 안전망: 단계가 "없음"인데 프로젝트 설정의 화면 파일 패턴에 편집이 닿으면 rabbitd가 그 편집을 거부하고 카드를 띄운다. (3) 주인이 입력창에서 직접 켠다. 화면이 아닌 일(서버 로직, 조사, 보안 수정)은 잠그지 않는다.
- **예외(건너뛰기 사유)**: 스킬에 적힌 다섯 가지 그대로다. 주인이 건너뛰라고 했다 / 화면에 보이는 변화가 없다 / 값이 정해진 수정(간격, 색 하나, 문구) / 기존 디자인에 맞추는 버그 수정 / 장애 같은 급한 수정. 에이전트가 사유를 붙여 건너뛰기를 요청할 수 있지만, 누르는 것은 주인이다.
- **시안 도구는 Figma다(주인 결정)**: 에이전트는 주인의 로컬 Figma 브리지(플러그인과 그것을 여는 MCP 서버)로 그린다. 대상 파일과 페이지는 프로젝트 설정에 둔다. 작업마다 그 페이지에 새 섹션을 만들고 이미 있는 노드는 고치지 않는다. 같은 작업의 수정 요청은 그 섹션 안에서 v2, v3로 이어 간다.
- **Figma가 연결되지 않았을 때**: 시안 단계를 시작할 때 rabbitd가 `system/init`의 MCP 서버 상태로 브리지를 확인한다. 연결되지 않았으면 이미지로 대신 만들지 않는다. 주인이 할 일을 카드로 보여 주고([다시 확인] / [건너뛰기]), 에이전트에게는 기다리라고 알린다.
- **흐름**: 시안(에이전트가 Figma에 그리고, 미리보기 PNG를 `.rabbit/mockups/<세션>/`로 내보낸 뒤 `design_submit`으로 노드 링크와 함께 제출한다. 이 폴더는 `.git/info/exclude`에 넣는다) → 승인 대기(검토 카드) → 승인하면 구현. 수정 요청은 다음 메시지로 가고 단계는 시안에 머문다. 승인하거나 건너뛰면 앱이 한 줄을 보낸다: "[rabbit] 시안이 승인되었다. 구현을 시작해도 된다." 구현 단계는 다음 디자인 판단이 걸릴 때까지 유지된다.

| 하네스 | 강제하는 곳 | 권고에 그치는 곳 |
|---|---|---|
| Claude Code | `can_use_tool`로 오는 파일 편집 도구 요청을 rabbitd가 경로를 보고 거부한다. 승인(FR-10)과 같은 통로다. S3 확인: acceptEdits 모드와 서브에이전트에서도 거부된다 | S3 확인: Bash와 MCP 도구는 이 잠금으로 막히지 않는다. Bash는 쓰기 위치도 알 수 없다. 샌드박스는 시작 폴더 안의 쓰기를 막지 않고 문서도 "보안 경계가 아니다"라고 적는다. 그래서 셸 명령은 주인에게 카드로 보낸다. 주인이 허용 규칙이나 auto 모드를 쓰면 이 카드를 거치지 않는다 |
| OpenCode | `edit` 권한은 경로 패턴으로 나눌 수 있고, `ask`는 클라이언트의 결정을 기다린다. rabbitd가 시안 폴더 밖이면 `reject`로 답한다 | 문서상 셸은 "host user's ... authority"로 돈다. `edit` 거부로는 셸의 쓰기를 못 막는다. 세션마다 규칙을 넣을 수 있는지와 ACP로 요청이 오는지는 확인되지 않았다 |
| Codex | `item/fileChange/requestApproval`를 거부한다. `turn/start`는 턴마다 샌드박스 정책을 바꿀 수 있어서 OS 수준으로 막을 수 있을 가능성이 있다 | 쓰기 가능한 폴더를 시안 폴더 하나로 좁힐 수 있는지 확인되지 않았다 |

어느 하네스든 마지막 그물은 사후 확인이다. 시안 단계의 턴이 끝나면 rabbitd가 `git status`로 미리보기 폴더 밖의 변경을 찾아 "위반" 배너와 diff를 보여 준다. 되돌리지는 않고, 되돌릴지는 주인이 정한다.

**Figma 쓰기는 잠금 밖이다.** S3에서 확인했듯이 쓰기 잠금은 MCP와 Bash를 막지 않는다. 그래서 Figma 브리지 호출은 그대로 통과한다. "새 섹션만 쓰고 기존 노드는 건드리지 않는다"는 강제가 아니라 권고다. 이렇게 다룬다. (1) 시안 단계를 시작할 때 앱이 보내는 한 줄에 대상 페이지, 새 섹션 이름, "기존 노드 수정 금지"를 넣는다. (2) 브리지의 쓰기 도구가 승인 요청(`can_use_tool`)으로 오면 rabbitd가 대상 노드가 이번 섹션 안인지 보고 밖이면 거부한다. 단, 주인이 그 도구를 허용 규칙에 넣었으면 볼 수 없고, 입력에 노드 ID가 있는지는 브리지에 달렸다(미확인). (3) 되돌리기는 Figma 버전 기록에 맡긴다. 반대로 구현 단계에서도 Figma 쓰기는 막지 않는다.

## 7. 원격 접속과 보안

v1은 한 사람이 쓰기에 맞춰 단순하게 간다.
- rabbitd는 주인의 Mac(결정됨)에서 돌고 기본으로 127.0.0.1에만 묶는다. 밖에서는 Tailscale(`tailscale serve`로 HTTPS, tailnet 안에서만)로 접속한다. 공인 포트를 열지 않고, 호스팅 릴레이도 쓰지 않는다.
- 페어링: 서버가 일회용 링크와 QR을 만든다(10분 안에 한 번만 쓸 수 있다). 기기는 그것으로 토큰을 받고, 서버에는 토큰의 해시만 남긴다. 기기 목록에서 취소할 수 있고, 30일 동안 쓰지 않으면 만료된다. 사용자가 한 명이라 권한 범위는 "전체" 하나만 둔다.
- 권한은 연결할 때 한 번이 아니라 요청(메서드)마다 확인한다. 페어링 링크는 비밀번호처럼 다루고 로그나 URL 기록에 남기지 않는다.
- 하네스의 자격 증명은 각 하네스가 갖는다. `OLLAMA_API_KEY`도 OpenCode의 공급자 설정에 두고, rabbit은 비밀을 보관하지 않는다.
- `claude -p`를 bare가 아닌 모드로 돌리면 프로젝트의 훅과 `.mcp.json`이 신뢰 확인 없이 실행된다. 그래서 프로젝트를 등록할 때 앱이 신뢰 확인을 받는다(FR-01).
- 원격 터미널은 머신 전체 권한과 같다. 페어링된 기기만 열 수 있다.
- **뒤로 미룬 것**: SSH 환경, 다른 머신으로 이어 가기, 권한 범위별 토큰, 새 기기 승인 코드, 호스팅 릴레이.

**Anthropic 정책이 어떻게 적용되나**(법률 판단은 아니다): 정책은 "third-party developers"가 "Claude.ai login"을 제공하거나 "on behalf of their users" 구독 자격으로 요청을 보내는 것, 그리고 자격 증명이나 세션 토큰을 "collect, store, or intermediate"하는 것을 금지한다. 반면 "an end user signing in to the unmodified Claude Code binary with their own Claude subscription"은 막지 않는다고 적혀 있다. rabbit은 주인이 설치한 수정하지 않은 `claude`를 주인의 머신에서 띄우고, 로그인은 `claude`가 제공하는 흐름으로 끝나며, 앱은 토큰을 건드리지 않고, 사용자는 주인뿐이다. 그래서 금지 대상에는 해당하지 않는다고 본다. 다만 같은 절에 "Agent SDK를 쓰는 개발자는 API 키 인증을 써야 한다(should)"는 문장이 있고, 문서는 `claude -p`도 "Agent SDK via the CLI"라고 부른다. 그래서 회색지대가 남는다. 주인은 구독 로그인으로 정했다. 대응: 사용 패턴을 개인의 평범한 사용 범위에 두고, 어댑터에서 API 키 환경 변수로 바꾸는 길을 막지 않는다.

## 8. 패키징과 egui 적합성 (Rust/egui는 주인이 정했고, 아래 구성은 내 추천이다)

### 8.1 패키징
- **macOS**: eframe 네이티브 앱과 rabbitd(launchd 사용자 에이전트로 상시 실행). 앱을 열 때 rabbitd가 없으면 띄운다.
- **웹**: 같은 `rabbit-ui`를 wasm으로 빌드하고(eframe의 웹 지원) rabbitd가 내준다. 폰도 처음엔 이것으로 쓴다.
- **모바일 네이티브**: eframe README는 네이티브 대상으로 "Linux, Mac, Windows, and Android"를 적고 iOS는 적지 않는다. iOS는 cargo-mobile2의 egui 템플릿 같은 비공식 경로뿐이다. 그래서 S1과 S4의 결과를 보고 정한다(FR-21).

### 8.2 순수 Rust egui 때문에 어려워지는 곳

| 요구 | egui/eframe에서 확인한 것 | 대응 |
|---|---|---|
| 한글 입력(macOS) | egui-winit이 winit의 IME Preedit/Commit을 TextEdit에 넘긴다. winit에 macOS 한국어 IME 이슈가 열려 있다: 조합 중 클릭해도 조합이 끝나지 않음(#4905), 조합 중 Cmd 단축키가 앱에 오지 않음(#4906). IME를 끈 뒤 조합이 남는 문제는 고쳐졌다(#4745) | S1 통과(이 Mac, 2026-12-30): 주인이 시험 앱에서 6가지 확인 항목이 모두 된다고 확인했다. #4905, #4906은 재현되지 않았다. 버전을 올릴 때마다 같은 항목을 다시 확인한다 |
| 한글 입력(웹, 특히 폰) | eframe은 숨긴 DOM 요소로 화면 키보드를 흉내 낸다. README는 이것이 항상 동작하지는 않고, 모바일 글 편집이 일반 웹앱보다 못하다고 적는다. 웹 입력 포커스(#4569), 모바일 웹 편집(#4500) 이슈가 열려 있다 | S1. 실패하면 입력창만 web-sys로 만든 진짜 DOM textarea를 캔버스 위에 띄운다(Rust 코드지만 egui 위젯은 아니다, 12장) |
| 모바일 앱 | Android는 공식 지원, iOS는 공식 목록에 없다 | 웹부터 시작하고 네이티브는 조건부(FR-21) |
| 글 선택·복사 | egui 0.26부터 Label의 글을 선택할 수 있다. 여러 항목에 걸친 선택은 확인하지 못했다 | S2 |
| 긴 스트리밍 타임라인 | 즉시 모드라 매 프레임 다시 그린다. `ScrollArea::show_rows`는 높이가 같은 줄만 가상화한다. 가변 높이는 `egui_virtual_list`(egui 0.33 대상) | 가변 높이 가상화와 레이아웃 캐시를 직접 만든다. S2 |
| 마크다운 | `egui_markdown` 0.2.1은 글 선택과 스트리밍 중 미완성 구문 닫기(`heal`)를 지원하지만 egui 0.38이 필요하다. `egui_commonmark` 0.23은 egui 0.34 | ultima가 0.37이라 둘 다 바로는 못 쓴다. `pulldown-cmark`로 파싱해 ultima 토큰으로 직접 그린다 |
| 터미널 | `egui_term` 0.1.0은 egui 0.31 대상이고 개발 중이다. `alacritty_terminal`, `portable-pty`가 있다 | 상태는 alacritty_terminal로, 그리기는 직접 한다. 한글이 들어간 고정폭 폴백 글꼴이 필요하다 |
| diff | 전용 위젯이 없다 | git diff를 파싱해 가상화한 줄 목록으로 그린다. ultima CodeBlock의 하이라이터를 다시 쓴다 |

### 8.3 ultima-egui에 있는 것과 만들 것

| 화면 요소 | ultima-egui에 있음 | 만들 것 |
|---|---|---|
| 앱 틀 | `AppShell` `Sidebar` `Resizable` `Drawer` `Dialog` `toast` `CommandMenu` | 세 칸 배치, 폰에서는 한 칸 전환 |
| 모드 탭·배지 | `Tabs` `SegmentedControl` `Badge` `tooltip` | 적용 상태 로직, Tab 키 처리 |
| 입력창·스킬 | `TextArea` `Chip` `Combobox` `CommandMenu` | `/` 자동완성, 조합 중 키 처리 |
| 타임라인 | `Timeline`(활동 기록용이라 항목을 한 번에 다 그린다) `Spinner` `Collapsible` `Card` | 스트리밍 대화 타임라인, 가상 스크롤, 도구 호출·승인 카드·서브에이전트 묶음 |
| 마크다운·코드 | `CodeBlock`(가벼운 하이라이터) `code` | 마크다운 렌더러 |
| diff·파일 | `TreeView` `FileIcon` | 줄 단위 diff 뷰 |
| 터미널 | 없음 | 터미널 뷰 |

### 8.4 먼저 할 스파이크
- **S1 한글 입력**: eframe 0.37과 ultima `TextArea`로 최소 앱을 만든다. 문장 세트: 받침으로 끝나는 문장, "합죽선" 같은 연속 음절, 한영 섞기, 조합 중 Enter·Tab·Esc·Cmd+A·클릭, 앱 시작 직후 첫 글자. macOS 네이티브, Mac의 Safari·Chrome(wasm), 폰 브라우저에서 돌린다. 통과 = 빠지거나 겹치는 글자 0. **macOS 네이티브는 통과했다**(주인이 확인: 첫 음절 Enter, 조합 중 Tab·클릭·Cmd+A·Cmd+V, `/` 팝업). 웹(wasm)과 폰은 남았다.
- **S2 긴 타임라인**: 항목 5,000개와 긴 마크다운 응답을 스트리밍하면서 스크롤, 선택, 복사를 해 본다. 프레임 시간을 재서 끊김이 없는지 본다.
- **S3 Claude Code 교체형 재시작**: 끝남(claude 2.1.345). 결과는 11장의 "확인된 것"에 있다.
- **S4 iOS 빌드**(폰이 iPhone일 때만): cargo-mobile2의 egui 템플릿에 ultima 테마를 얹고 실기기에서 S1을 다시 돌린다.

## 9. 마일스톤

- **M0 스파이크**: S1의 웹·폰 부분과 S2(S1 macOS와 S3는 끝났고, S4는 선택). M1은 이 결과를 기다리지 않는다. 결과로 웹 입력창 우회책과 모바일 경로가 정해진다.
- **M1 (실제로 쓰기 시작)**: rabbitd와 macOS 네이티브 앱, Claude Code만 지원한다. FR-00–11, FR-22–28(Claude Code): 모드 탭, 적용 표시, Claude Code 스킬 선택, 디자인 먼저 단계(Figma 시안) 포함. 승인 통로와 이미지 표시를 다시 쓰므로 작은 일이지만, Figma 브리지 연결은 M1 시작 전에 확인한다. 끝 = 주인이 실제 작은 일 하나를 rabbit으로 끝낸다.
- **M2**: 원격 접속(Tailscale과 페어링), 웹(wasm) 클라이언트와 폰 배치, diff, 터미널, 서브에이전트 타임라인. FR-12–15, FR-18.
- **M3**: OpenCode(ACP)와 Ollama Cloud. Claude가 아닌 하네스로 모드·스킬을 전달하고 빠진 기능을 표시한다. FR-16, FR-17, 그리고 FR-09와 FR-24의 나머지.
- **M4**: Codex, worktree, SSH, 네이티브 모바일(조건부). FR-19–21.

## 10. 위험

- **한글 입력**: macOS 네이티브는 S1에서 통과했다. 웹(wasm)과 폰은 아직 확인하지 않았고, eframe 문서가 모바일 웹 편집이 약하다고 적고 있어 여전히 큰 위험이다. egui나 winit을 올리면 다시 깨질 수 있다.
- **모바일**: iOS는 eframe 공식 대상이 아니고, wasm은 모바일 글 편집이 약하다. 폰에서 긴 입력은 불편할 수 있다.
- **egui 생태계의 버전 어긋남**: ultima는 0.37인데 쓸 만한 crate는 0.31–0.38에 흩어져 있다. 그래서 마크다운, diff, 터미널, 가상 타임라인을 직접 만드는 양이 늘어난다.
- **즉시 모드 성능**: 긴 세션에서 매 프레임 레이아웃 비용이 든다(S2).
- **정책**: 구독 로그인(주인이 결정)은 회색지대다(7장).
- **Figma 의존**: 시안 단계는 Figma 앱과 브리지가 켜져 있어야 진행된다. 일부러 이미지로 대신하지 않으므로, 꺼져 있으면 멈춘다. 기존 노드 보호는 권고에 그친다.
- **디자인 잠금의 빈틈**: 셸 명령, MCP 도구, 허용 규칙을 거치면 잠금을 피할 수 있다. 사후 확인(6.5)으로 드러내기만 한다. 화면 패턴을 잘못 잡으면 막아야 할 편집을 놓치거나, 작은 수정마다 건너뛰기를 눌러야 한다.
- **하네스 변경**: CLI 이벤트 형식이 자주 바뀐다. 어댑터에 계약 테스트를 두고, `system/init`의 `capabilities`로 기능을 감지한다.
- **모드 스킬이 Claude Code를 전제로 쓰였다**: 다른 하네스에서는 "부분"으로 표시한다. 누적형 전환에서는 두 모드가 섞일 수 있다. 원격 터미널은 토큰이 새면 머신을 빼앗기는 통로다.

## 11. 확인되지 않은 것

- 폰 브라우저와 Mac 브라우저의 wasm에서 한글 입력과 화면 키보드가 쓸 만한가(S1 남은 부분).
- eframe로 iOS 앱을 만들 수 있는가. 여러 타임라인 항목에 걸쳐 글을 선택할 수 있는가. 웹 클라이언트에서 클립보드 복사가 되는가.
- `agent-client-protocol` crate의 어느 버전이 opencode의 ACP v1과 맞는가(docs.rs에 0.x와 5.0이 섞여 보인다).
- Codex의 `developer_instructions`가 스레드에 유지되는가. OpenCode에서 ACP로 `@스킬ID` 언급이 동작하는가.
- Ollama Cloud 모델로 에이전트의 도구 호출이 안정적으로 되는가. 개인 앱에서 Codex 구독 로그인을 써도 되는가.
- 디자인 잠금: 샌드박스의 쓰기 허용 폴더를 시안 폴더로 좁힐 수 있는가. Codex에서 쓰기 가능 폴더를 지정할 수 있는가.
- Figma 브리지: 도구 이름과 노드 ID가 입력에 들어오는가, PNG 내보내기 방법, 연결 상태가 `system/init`의 MCP 서버 상태로 드러나는가. 다른 하네스(OpenCode, Codex)에서 같은 브리지를 쓸 수 있는가.

**확인된 것**(S3, claude 2.1.345 / OpenCode 2.4.3 ACP 탐침)
- resume한 세션은 기본으로 예전 추가 시스템 프롬프트를 유지한다. `--system-prompt-snapshot off`를 주면 새 프롬프트만 적용된다. 어댑터는 이 옵션을 항상 넘긴다.
- `system/init`이 스킬 목록을 준다(플러그인 스킬과 슬래시 명령 포함).
- 도구 승인과 AskUserQuestion이 `--permission-prompt-tool stdio`의 `can_use_tool`로 온다. 답은 `updatedInput.answers`에 넣는다.
- 디자인 잠금은 파일 편집 도구를 막는다(acceptEdits, 서브에이전트 포함). Bash와 MCP 도구는 막지 못한다.
- macOS 네이티브 한글 입력(eframe 0.37 + ultima-egui): 주인이 시험 앱에서 6가지 확인 항목 통과를 확인했다(2026-12-30).
- OpenCode ACP: `initialize`, `session/new` 동작, 모드 build/plan, Ollama Cloud 모델 32개 노출, 사용 가능한 명령에 deck/tweak이 있다.

## 12. 주인이 정할 것

1. **폰 OS**: Android이면 eframe 공식 네이티브 경로가 있다. iPhone이면 웹(wasm)으로 시작하고 iOS는 S4 뒤에 정한다. 추천: 어느 쪽이든 웹부터.
2. **웹 입력창 우회책**: S1에서 웹 한글 입력이 실패하면 입력창만 DOM textarea(web-sys, Rust 코드)로 바꿔도 되는가. 추천: 허용. "순수 egui"에서는 벗어나지만 "순수 Rust"는 지킨다.
3. **ultima-egui의 egui 버전**: 주인의 ultima 저장소에서 0.38로 올리면 `egui_markdown`을 쓸 수 있다. 추천: M1까지는 0.37로 고정하고 마크다운은 직접 만든다. 올리는 일은 ultima 쪽 작업으로 따로 한다.

## 부록: 출처 (2026-12-30 확인)

- Anthropic 법률·준수: https://code.claude.com/docs/en/legal-and-compliance
- Claude Code 헤드리스(`-p`, stream-json, `--bare`, `-p`에서 스킬 사용): https://code.claude.com/docs/en/headless
- T3 Code(MIT, 상표 제외): https://github.com/pingdotgg/t3code · 구조 `docs/internals/01_architecture.md` · 원격 `docs/user/remote-access.md`
- Codex app-server: https://learn.chatgpt.com/docs/app-server · Codex 스킬: https://learn.chatgpt.com/docs/build-skills
- OpenCode 에이전트 https://opencode.ai/docs/agents/ · 키 설정 https://opencode.ai/docs/keybinds/ · 스킬 https://opencode.ai/docs/skills/ · ACP https://opencode.ai/docs/cli/acp/ · 서버 https://opencode.ai/docs/server/
- Ollama Cloud: https://ollama.com · https://docs.ollama.com/cloud · Anthropic 호환 https://docs.ollama.com/api/anthropic-compatibility
- egui/eframe: https://docs.rs/crate/eframe/latest/source/README.md · https://github.com/emilk/egui/issues/4569 · https://github.com/emilk/egui/issues/4500
- winit macOS 한국어 IME: https://github.com/rust-windowing/winit/issues/4905 · https://github.com/rust-windowing/winit/issues/4906 · https://github.com/rust-windowing/winit/pull/4745
- crate: https://docs.rs/crate/egui_markdown/latest · https://docs.rs/crate/egui_commonmark/0.23.0 · https://docs.rs/crate/egui_term/latest · https://docs.rs/crate/egui_virtual_list/latest · https://docs.rs/portable-pty · https://docs.rs/crate/alacritty_terminal/latest · https://agentclientprotocol.com/libraries/rust.md
- cargo-mobile2(egui 템플릿, iOS): https://github.com/tauri-apps/cargo-mobile2
- 디자인 잠금 근거: Claude Code 샌드박스 https://code.claude.com/docs/en/sandboxing · OpenCode 권한 https://opencode.ai/docs/permissions/
