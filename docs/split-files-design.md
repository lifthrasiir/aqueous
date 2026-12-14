# 큰 파일을 여러 segment에 나누어 담기

지금 `-S`는 파일 경계에서만 segment를 닫는다. 파일 노드의 내용은 한 segment의 leaf 출력 하나이고 segment는
자기완결이라(S13), 1 GB 파일은 `-S 100M`이어도 한 segment에 든다. 파일을 명시적으로 잘라 다음 segment에서
이어 쓰는 방법이 필요한 곳은 둘이다.

- **파이프로 읽는 디코더.** 한 segment의 이름은 끝의 metadata block에서야 오므로, stdin에서 푸는 디코더는
  metadata block이 올 때까지 그 segment의 내용을 spool한다. 큰 파일이 든 segment는 통째로 쥔다. 인코더도
  `-o -`에 큰 stdin을 받으면 지금은 통째로 spool한다(`stdio::spool_in`).
- **크기가 정해진 볼륨.** 볼륨마다 크기 상한이 있고, 볼륨 하나하나가 따로 읽혀야 한다.

## 정한 것

### 표기: append form (spec, "Continuing a file")

이어지는 조각은 새 구조 없이 formula로 쓴다. 출력 |o|가 `Concatenate(Slice(I, 0, N), …)`이고 I가 같은 경로
P의 [0, N)을 통째로 가져오는 import이며 N이 앞선 결과에서 P의 길이이면, |o|는 "P 뒤에 나머지를
붙인 것"이다. spec은 이 모양을 append form으로 정의하고, 디코더가 이를 알아보고 이어 붙여도 된다(MAY)고 둔다.
해석 규칙이 아니라 같은 formula를 쓰는 한 방식이므로, 알아보지 못하는 디코더도 같은 결과를 낸다.

- **import의 종류는 파일의 출처로 정한다.** 같은 아카이브의 앞 segment가 준 파일이면 internal(stdout 스트림의
  segment 사이), base의 파일이면 external(볼륨 사이: 볼륨 N+1에게 앞 볼륨들의 파일은 base의 것)이다.
  spec의 import 정의를 이렇게 바꿨다(O26–O30). internal은 앞 segment가 준(given) 경로만, external은 어느 앞
  segment도 주지 않은 경로만 읽고, 둘 다 preceding result의 파일을 읽는다. 처음 안은 internal import가 base까지
  읽게(옛 O5) 해서 규칙을 하나로 두는 것이었다. 버린 이유는 둘이다. 옛 정의에서는 external import가 앞 segment가
  바꾼 뒤에도 원래 base를 읽었다. 그래서 base를 제자리에서 갱신하는 디코더가 원래 base를 끝까지 보존해야 했다.
  또 볼륨을 한 아카이브로 합치는 데는 어차피 도구가 필요하고, 그 도구가 external을 internal로 바꾸면 된다.
- **경로를 먼저 알리기.** import block을 formula 바로 뒤에 둔다(SHOULD). 그러면 순서대로 읽는 디코더가 붙일
  바이트보다 먼저 P와 N을 안다. 목적지 엔트리는 여전히 metadata block에서야 확정되므로, 디코더는 "목적지 = P"로
  추측해 바로 붙이다가 metadata가 다른 곳을 가리키면 그 바이트를 옮긴다.
- **append 전용 non-critical hint block은 두지 않았다.** hint가 있어도 디코더는 결국 append form인지 확인해야
  하고, 경로를 먼저 알리는 일은 블록 순서로 된다. 남는 이득은 의도를 표시하는 것뿐인데, 그것은 spec의 정의와
  compressor의 SHOULD로 충분하다. ext. metadata에 `continues` 같은 키를 두는 안은 버렸다. 해제 결과가
  metadata의 값에 따라 달라지면 안 되고, 모르는 정수 키는 실어 나르기만 하므로(A53) 옛 디코더가 조용히
  잘못 읽는다.
- **`remaining-size` (-9, entry extra, `uint`).** 마지막이 아닌 조각에 남은 길이를 적는다. 이것이 없으면
  최종 길이를 미리 알 수 없다. 0은 "이어지지만 길이를 모름"이다(파이프 입력). 해석 결과에는 영향이 없다. 다음 조각이
  노드를 extra째 바꾸므로, 결과에 남는 것은 아카이브가 파일이 다 차기 전에 끝난 경우뿐이다. 디코더는 그 파일을
  미완성으로 보고한다(SHOULD). 길이를 모르는 인코더는 입력이 끝나야 마지막 조각을 안다. 조각을 낸 직후 입력이
  끝나면, import만 Concatenate하는(덧붙이는 바이트가 없는) 조각 하나로 0을 지운다.

### 해시: O(n)

`import_checksum`(SHA-512/256)은 조각마다 앞부분 전체를 덮는다. SHA-2는 입력을 차례로 처리하고 상태를 복사할
수 있다(`sha2`의 hasher는 `Clone`).

- 인코더는 파일을 한 번 훑으며 조각 끝마다 상태를 복사해 finalize한다.
- 조각을 차례로 적용하는 디코더(한 번에 여러 볼륨, 또는 stdin 스트림)는 열린 파일마다 쓴 만큼의 상태를 쥔다.
- overlay 하나를 따로 적용하면 base 파일을 한 번 해시한다. 따로 적용하는 이상 피할 수 없고, 적용 한 번에 한
  번이다.
- 임의 접근으로 마지막 조각만 읽는 경우에도 조각 체인을 거슬러 찾은 뒤 앞에서부터 hasher 하나로 평가해야 한다.
  조각마다 따로 해시하면 O(n²)이다.
- output checksum(XXH64)을 |o|에 두면 파일 전체를 덮는다. 이것도 상태를 쥐면 O(n)이고, #checksums의 SHOULD와
  archival profile이 요구하는 "파일마다 checksum"이 그대로 성립한다. 그래서 append form은 output checksum을
  막지 않는다.

### 볼륨

첫 볼륨은 `.aqr`(standalone), 그다음부터는 `.aqo`(overlay)다. 볼륨 N+1의 base는 볼륨 1..N을 적용한 결과다.
볼륨을 넘는 파일은 append form으로 잇는다. data pointer는 아카이브를 넘지 못하므로 볼륨 사이의 공유는 import로만
한다. O17(base는 명시적으로 받을 때만)은 볼륨 묶음을 읽는 쪽이 "앞 볼륨들의 결과"를 base로 넘기는 것으로
만족한다. `.aqo` 하나를 base 디렉터리에 따로 적용하는 것도 이론상 그대로 된다.

## 다른 형식은 어떻게 하나

- **바이트 분할:** 7z(`.001`), ZIP split, `split`/`cat`. 형식이 모르고 압축을 잃지 않지만, 앞 볼륨만으로는
  대개 풀 수 없다.
- **이어지는 엔트리:** RAR(볼륨마다 파일 헤더를 반복하고 "앞에서 이어짐/다음으로 이어짐" 플래그), GNU tar
  멀티볼륨(`M` 헤더에 offset과 원래 크기), ARJ(플래그 둘과 시작 위치), CAB(folder 번호 자리의 특수값), WIM
  split(part마다 온전한 헤더이고 리소스는 나누지 않는다). 모두 경로가 데이터 **앞**에 있다. 우리 append form은
  import가 그 역할을 한다.
- **경계를 넘는 압축 상태:** CAB folder, RAR. 첫 볼륨이 없으면 뒤 볼륨이 쓸모없다. 우리는 segment가 자기완결이라
  이렇게 할 수 없다. 대신 앞부분의 꼬리를 import해 접두 사전으로 쓰면 된다(해시 비용은 꼬리만큼).

## 남은 일

1. **aqr-archive와 aqr-decompress: 붙이기 경로.** 해석은 지금도 맞다(conformance `continued-file`). 남은 일은
   다음과 같다.
   - 추출할 때 append form을 알아보고 앞부분을 다시 쓰지 않는다.
   - 열린 파일마다 SHA-512/256과 XXH64 상태를 쥔다.
   - 임의 접근에서 조각 체인을 찾는다.
   - stdin 스트리밍 디코더가 "목적지 = P"로 추측하고, 틀리면 바이트를 옮긴다.
2. **`remaining-size` 보고.** 추출은 마지막으로 적용한 아카이브에 남은 것을 미완성으로 알리고(exit 7),
   `-t`는 크기 뒤에 `+`를 붙인다. `segment-status`의 보고와 합치는 것은 남았다.
3. **`.aqo` 지원.** 쓰기, 읽기, base 지정, segment 단위로 제자리 적용하기(O30: 붙이기는 앞 N바이트를 건드리지 않으므로 같은 segment의
   다른 import는 옛 길이 N으로 해석된다).
4. **인코더.**
   - 파일 분할 옵션: 기본은 끄고, 볼륨의 상한이 엄격할 때만 강제로 자른다.
   - stdin을 S 바이트씩 받아 바로 조각으로 낸다.
   - 조각 경계에서 SHA 상태를 복사한다.
   - 재압축기 경계(tar 멤버, ZIP 로컬 헤더)에서 자른다. 재압축 이득이 큰 파일은 자르지 않는다.
5. **stdin 하나를 stdout으로.** metadata 없는 아카이브(C36)는 이미 스트리밍 형식이므로 인코더만 고치면 된다.
   청크마다 parcel을 바로 내보낸다. 1–4와 별개다.
6. **볼륨 묶음.** 만들기는 `-S SIZE!`이다(`crates/aqr/src/volume.rs`). 파일을 entry 순서로 볼륨이 차는
   만큼 담고, 차는 곳의 파일을 자른다(hard link와 fork가 없는 파일만). 다음 볼륨들은 그 파일을 append
   form으로 잇는다(external import와 data block, 재압축하지 않음, `SegmentWriter::continued`). 볼륨이 담을 입력의
   양은 만들어 봐야 알므로, 앞 볼륨의 비율로 시작한다. 넘치거나 많이 모자라면 다시 만들고(최대 5번, 넘친 것과
   맞는 것 사이를 보간), 맞는 것 중 가장 큰 것을 남긴다. 첫 볼륨은 파일이 아닌 entry를 모두, 마지막 볼륨은
   디렉터리를 메타데이터째 다시 준다. 남은 일은 다음과 같다.
   풀 때는 `-d NAME.000.aqr`(또는 볼륨 이름의 `.aqo`를 `--base`로 적용)가 다음 번호의 `.aqo`를 있는 만큼
   제자리로 적용한다(`decompress::next_volume`). 마지막으로 적용한 아카이브에 `remaining-size`가 남은
   파일이 있으면 미완성으로 알리고 exit 7이다. `-t`는 그런 파일의 크기 뒤에 `+`를 붙인다. 남은 일은 다음과 같다.
   - `-K`로 볼륨 묶음 검사하기, `--auto-dir`와 함께 적용하기.
   - 다시 만드는 비용(큰 볼륨에서는 재압축을 몇 번 한다).
   - 잘린 파일의 첫 조각은 재압축되지만 이어지는 조각은 저장만 한다.
   - 볼륨마다의 `segment-status`, 앞 볼륨만으로 부분 추출하기, 이어 붙이기(append form을 알아보고 앞부분을
     다시 쓰지 않기, 남은 일 1).
