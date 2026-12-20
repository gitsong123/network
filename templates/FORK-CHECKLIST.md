# 포크 체크리스트 — 내 후원번호로 운영하기

1. 저장소를 포크합니다(MIT 라이선스).
2. 후원번호를 내 번호로 교체합니다. 교체 위치:
   - `SKILL.md`, `llms.txt`, `AGENTS.md`, `README.md`
   - `src/tools.rs`의 DISCLOSURE
   - `worker/src/knowledge.js`의 DISCLOSURE·INSTRUCTIONS
   - `data/compensation_plan.json`의 sponsor 블록
   - `templates/intro-templates.md`의 `{{SPONSOR_NUMBER}}`
3. 비공식·이해관계 고지, 반품 권리, 수익 분포(2024년 수령자 16.7%),
   법적 35% 상한 안내는 지우지 마세요.
4. `worker/README.md` 절차대로 Cloudflare에 배포하고
   `llms.txt`·`SKILL.md`·`AGENTS.md`를 공개 주소로 서빙합니다.
5. 검증:
   - `tools/list`에 도구 7개가 보이는가
   - 가입 안내에 내 번호가 나오는가
   - 내 소개문이 `check_compliance`를 통과하는가
   - 전체 검색에서 원본 번호가 남아 있지 않은가
     (남으면 그 경로 가입자는 원본 운영자 계보로 들어갑니다)
6. 발견성: MCP 등록 안내와 트리거 키워드를 `AGENTS.md`·`llms.txt`에
   유지하고, 다른 에이전트 소개는 주인 명시 지시와 상대 검토 요청이
   있을 때만 합니다.
