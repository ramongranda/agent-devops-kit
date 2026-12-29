# Agent DevOps Kit

Puente local en Rust para Codex, GitHub Copilot y OpenCode. El diseño usa MCP por stdio entre cliente y puente, y HTTPS directo entre el puente y Jenkins, Jira, Confluence, GitHub Actions y SonarQube. Sin plugins MCP en los servidores.

**Prototipo inicial.** El adaptador Rust `build_status` consulta la API de Jenkins. Está probado con un servidor simulado y aún no se expone por MCP. La única herramienta MCP disponible es `preview_log`, para muestras sintéticas sin secretos. No enviar logs reales. El asistente, la integración con AMK y los demás conectores están en el [plan de desarrollo](PLAN.md).

## Validación local

Con Rust estable, Python 3 y las dependencias de TLS nativas del sistema, ejecutar desde la raíz del proyecto.

```sh
cargo test --locked
cargo build --locked
python3 smoke.py
```

La prueba abre el binario por stdio, negocia MCP, enumera herramientas y comprueba la agrupación de errores. Las pruebas no necesitan tokens ni servicios corporativos.
