Phase 0 — Research
[x] Crear corpus de datos y consultas reproducibles
[x] Preregistrar hipótesis y métricas
[x] Medir Zstd, FastCDC y BLAKE3 (LZ4 no medido)
[x] Medir SQLite FTS5 y Tantivy (Xet: solo comparación de diseño)

Phase 1 — Storage engine
[x] Implementar CAS local
[x] Diseñar pack format experimental
[x] Implementar compresión adaptativa
[x] Validar reconstrucción byte a byte
[x] Pruebas de recuperación ante fallos (SIGKILL + corte de energía simulado via PowerLossBackend + inyección de fallos en cada E/S de compactación/GC + test aleatorio contra modelo de referencia; corte físico NVMe pendiente)
[x] Compactación por retención, pins de snapshots y GC seguro (Phase 1.2: corregidos resurrección de claves borradas, reutilización de versiones, commit concurrente con compactación, GC bajo lectores, nivel de compresión al recompactar)
[x] Auditoría independiente y reproducción de resultados de Phase 1.1 (AUDIT.md)

Phase 2 — Retrieval engine
[x] Índice textual y de metadatos (particionado por namespace v2 + caché LRU acotada)
[x] Lecturas parciales
[x] Ranking determinista
[x] Presupuestos de contexto y citas exactas verificadas (100% byte-exact en LongMemEval)
[x] Búsqueda entre namespaces con BM25 global definido y probado
[~] Evaluación con agentes reales (LongMemEval recuperación + baseline BM25 por fragmentos; sin QA con LLM; 5.53M fragmentos reales medidos, 10M pendiente; MS MARCO/BEIR pendiente)

Phase 3 — Remote infrastructure
[~] Implementar backend R2/S3 (implementado y auditado contra specs R2/S3, validado con emulador; bucket R2 real pendiente)
[ ] Desplegar primer nodo Linux
[~] Persistencia remota y manifests (protocolo CAS + fencing implementado; validación en R2 real pendiente)
[ ] Pruebas de carga con k6
[ ] Cuotas y aislamiento multi-tenant

Phase 4 — Developer preview
[ ] SDK TypeScript y Python
[ ] Servidor MCP
[ ] CLI de administración
[ ] Documentación y ejemplos
[ ] Validación con usuarios externos

Phase 1.1 status & verdicts: see PHASE1.1.md (GO: A, B, D; PARTIAL: C, E, F) and BENCHMARKS.md.
Phase 1.2 status & verdicts: see PHASE1.2.md (GO: audit/correctness, C retrieval, D lifecycle; PARTIAL: A ingest, B compression, E remote/portability). Branch `claude/upbeat-wright-l19uir`, not merged.
Phase 1.3 status & verdicts: see PHASE1.3.md (GO: baseline reproduction, B cache churn, E correctness (scope-limited); PARTIAL: A modularity, F retrieval, G portability; NO-GO: C native kernels (none justified), D storage I/O (not executed)). Branch `claude/festive-franklin-fpf2dl`, not merged.
