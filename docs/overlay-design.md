# overlay 아카이브(`.aqo`)의 명령줄

aqr로 overlay 아카이브를 풀고 만드는 방법을 정한다. 포맷은 spec의 "Overlay archives", "Reading a base",
import의 뜻은 "Import resolution"이 정한다. 볼륨(앞 볼륨들의 결과를 base로 하는 `.aqo`의 사슬)과 append form은
`split-files-design.md`가 다룬다.

## 풀기

풀기는 함수 `extract(archive, base) -> base-new`이다. 인자마다 지정하는 방법이 따로 있다.

- `archive`는 입력 인자로 준다. 경로는 실행한 곳을 기준으로 푼다(`-C`와 무관, tar와 같다).
- `base`는 `--base PATH`(디렉터리나 파일)나 `--base-archive FILE`(그 아카이브의 값)로 준다. 경로는 `-C`를
  기준으로 푼다(`-o`와 같다). `--base`에 아카이브도 받으면, 우연히 `.aqr`인 단일 파일 base와 구별할 수 없다.
  그래서 둘을 나눴다.
- `base-new`는 `-o`로 준다. 경로는 `-C`를 기준으로 푼다. 주지 않으면 standalone 아카이브와 같이
  `<-C>/<이름에서 .aqo를 뺀 것>`이다.

`-C`는 tar와 같이 동작한다(다르면 버그다): 아카이브 경로에는 붙지 않고, 풀 때는 출력 쪽 경로(`-o`, `--into`,
`--base`, `--base-archive`)의 기준이다.

규칙은 다음과 같다.

- **base는 항상 명시한다.** overlay 아카이브에 base가 없으면 오류다(O17). 이름이 `.aqo`이면 읽기 전에
  사용법 오류(exit 2)로 알린다. 이름으로 알 수 없는 것(표준 입력 등)은 header를 읽고 base failure(exit 8)이다. standalone 아카이브에 base를 주어도
  오류다. spec상 결과는 같지만, 사용자는 무언가를 착각한 것이다.
- **제자리 적용은 `-o`가 base를 가리킬 때만** 한다(`--base . -o .` 등). 기본 출력이 우연히 base와 같은
  곳이면 덮어쓰지 않고 실패한다. 제자리 적용이 아니면 base는 건드리지 않는다. 결과는 base를 복사한 위에
  overlay를 적용한 것이다. 제자리 적용이고 base와 결과의 종류가 다르면(파일과 디렉터리) 실패한다.
- **base는 압축할 때와 같은 것을 읽는다**(내용, 종류, 압축의 walker가 읽는 메타데이터). 그 위에 overlay가
  준 노드와 extra로 갱신한다(spec의 merge 규칙). 제자리 적용이 아니면, 바뀌지 않은 base의 노드도 그
  메타데이터째 결과에 옮긴다.
- **도중 실패는 `-d`와 같다**는 것이 처음 결정이었다(된 만큼 남기고, 단위는 segment). 구현은 더 보수적이다.
  overlay의 tree 전체(segment를 merge한 것)를 출력 옆의 임시 디렉터리(`.NAME.aqr-apply-PID`)에 보통의
  extractor로 먼저 다 푼다. 이때 external import는 아직 손대지 않은 base를 읽는다. 다 풀린 뒤에야 출력에
  넣는다. 넣는 단계는 다음과 같다.
  1. segment가 지운 경로(tombstone과, 디렉터리가 아닌 노드가 덮은 경로)를 출력에서 지운다. link는 따라가지
     않는다.
  2. 임시 디렉터리의 노드를 하나씩 이름 바꾸기로 옮긴다. 디렉터리는 출력의 디렉터리와 merge하고, 그
     디렉터리의 extra를 적용한다(merge된 tree의 extra이므로, overlay가 준 것이 없으면 아무것도 바꾸지 않는다).

  푸는 중에 실패하면 아무것도 적용하지 않는다. 출력은 그대로이고 임시 디렉터리는 지운다. 그래서
  import는 무엇을 쓰기 전에 모두 읽고 검증된다(O30). segment 단위의 부분 적용은 하지 않는다. 부분 적용한
  결과는 어느 segment까지의 결과와도 같지 않을 수 있기 때문이다. 따라서 `--atomic`이 따로 할 일은 넣는 단계를
  원자적으로 하는 것뿐인데, 파일 시스템의 한계로 할 수 없다. 넣는 도중의 실패(권한 등)는 그대로 알린다.
- **`-t`(목록)는 base를 받지 않는다.** overlay 자신이 주는 것(추가, 교체, tombstone으로 지우기)을 보여 준다.
  base가 있어도 더 보여 줄 것이 별로 없다.
- **`-K`(검사)는 푸는 것에 가까우므로 base를 받는다.** import의 요구 사항(경로, 범위, checksum)까지 검사한다.

### GUI

- 지금은 더블클릭으로 적용만 한다. `.aqo`는 "열기" 대신 "적용하기..."이다. base 디렉터리를 고르게 한 뒤,
  최종 확인(어디에 제자리로 적용하는지, 추가·교체·삭제의 수)을 한 번 더 받는다.
- mount, 미리보기, `--ipc`의 `.aqo`는 나중에 한다.

## 만들기

- `--base`가 없으면 지금과 같다. `--base`(또는 `--base-archive`)가 있으면 그것을 기준으로 `.aqo`를 만든다.
- 무엇이 바뀌었는지는 `-a`와 같이 판단한다(크기와 수정 시각, 옮긴 파일은 import).
- 사라진 것의 tombstone은 `-s`일 때만 쓴다(`-a`와 `-s`의 관계와 같다).
- `-a`와 같이 쓰면 기존 `.aqo`에 segment를 덧붙인다.
- 바뀐 파일은 base의 파일을 external import해 차분으로 압축할 수 있다. import할 대상은 base의 아무
  파일이나 될 수 있어서 후보가 아주 넓다. 그래서 probing을 많이 최적화해야 성능에 영향을 주지 않는다.
  우선은 같은 경로의 파일끼리만 엮는다. 그것만으로도 요구의 대부분이 해결된다.

## 볼륨의 이름

`name.000.aqr`, `name.001.aqo`, `name.002.aqo`, ...이다. 시작 번호는 0이 아니어도 된다(`name.012.aqr`,
`name.013.aqo`, ...). 첫 볼륨만 `.aqr`(standalone)이다.

이름은 `\.(?:[0-9]{3}|[1-9][0-9]{3,})\.aq[ro]$`로 알아본다. 숫자는 적어도 3자리로 채우고, 3자리를 넘으면 앞에
0을 붙이지 않는다. 그러면 다음 볼륨의 이름이 하나로 정해져, 디렉터리를 훑지 않고 그 파일만 열면 된다. 풀 때의
기본 출력 이름은 번호까지 뗀 `name`이다(standalone 볼륨도 같다, `decompress::stem`).

## 남은 일

- 풀기: `-d`, `-K`, `-Z interpret`은 base를 받는다(`crates/aqr/src/apply.rs`, aqr-archive의
  `Runner::base`). `-t`는 base 없이 overlay가 더하거나 바꾸는 것과
  tombstone으로 지우는 것(`<GONE>`, `-q`나 경로를 줄 때는 빼고)을 보인다(`apply::NoBase`). `--base-archive`는 base 아카이브를 메모리에
  모두 푼다(큰 base에는 맞지 않다).
- 만들기: `-c --base`/`--base-archive`가 `.aqo`를 만든다(`append::overlay`, `-a`의 `diff`). 바뀌지 않은
  내용의 파일은 base에서 external import한다(같은 경로 먼저, 그다음 크기와 checksum이 같은 아무 파일,
  `append::reuse_base`). 바뀐 파일을 base의 옛 파일에 대한 차분으로 압축하는 것은 아직 없다. data
  pointer는 base를 가리킬 수 없어서, import한 leaf를 source로 하는 patch가 필요하다. 기존 `.aqo`에 덧붙이는
  것(`-a --base`)은 아직 거부한다(없으면 새로 만든다). overlay끼리의 hard link group, 단일 파일 overlay도
  아직 만들지 않는다.
- GUI의 "적용하기...". 볼륨은 `-S SIZE!`로 만들고 `-d NAME.000.aqr`로 차례로 푼다(`split-files-design.md`의
  남은 일 6).
