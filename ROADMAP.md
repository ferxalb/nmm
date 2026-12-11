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
[x] Pruebas de recuperación ante fallos (SIGKILL + corte de energía simulado via PowerLossBackend; corte físico NVMe pendiente)
[x] Compactación por retención, pins de snapshots y GC seguro

Phase 2 — Retrieval engine
[x] Índice textual y de metadatos (particionado por namespace v2 + caché LRU acotada)
[x] Lecturas parciales
[x] Ranking determinista
[x] Presupuestos de contexto y citas exactas verificadas (100% byte-exact en LongMemEval)
[~] Evaluación con agentes reales (LongMemEval recuperación + baseline BM25 por fragmentos; sin QA con LLM; 1.83M fragmentos reales medidos, 5M–10M pendiente)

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
