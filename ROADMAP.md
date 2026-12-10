Phase 0 — Research
[ ] Crear corpus de datos y consultas reproducibles
[ ] Preregistrar hipótesis y métricas
[ ] Medir Zstd, LZ4, FastCDC y BLAKE3
[ ] Medir Xet, SQLite y Tantivy

Phase 1 — Storage engine
[ ] Implementar CAS local
[ ] Diseñar pack format experimental
[ ] Implementar compresión adaptativa
[ ] Validar reconstrucción byte a byte
[ ] Pruebas de recuperación ante fallos

Phase 2 — Retrieval engine
[ ] Índice textual y de metadatos
[ ] Lecturas parciales
[ ] Ranking determinista
[ ] Presupuestos de contexto
[ ] Evaluación con agentes reales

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