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
[x] Pruebas de recuperación ante fallos (proceso; corte de energía pendiente)

Phase 2 — Retrieval engine
[x] Índice textual y de metadatos
[x] Lecturas parciales
[x] Ranking determinista
[x] Presupuestos de contexto
[~] Evaluación con agentes reales (LongMemEval recuperación; sin QA con LLM)

Phase 3 — Remote infrastructure
[ ] Implementar backend R2/S3
[ ] Desplegar primer nodo Linux
[ ] Persistencia remota y manifests
[ ] Pruebas de carga con k6
[ ] Cuotas y aislamiento multi-tenant

Phase 4 — Developer preview
[ ] SDK TypeScript y Python
[ ] Servidor MCP
[ ] CLI de administración
[ ] Documentación y ejemplos
[ ] Validación con usuarios externos

Phase 1 exit criteria: see BENCHMARKS.md §7 (GO condicional).
