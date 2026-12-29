# Plan de desarrollo

## Objetivo y límites

Un usuario registra sus credenciales una vez en [Agent Memory Kit](https://github.com/ramongranda/agent-memory-kit) y utiliza los mismos perfiles desde varios agentes del mismo equipo y cuenta. Los cinco sistemas forman parte de la primera versión. Cada uno se puede habilitar por separado. Sin dependencia de Jira Cloud ni de MCP remoto.

```mermaid
flowchart LR
  A[Codex / Copilot / OpenCode] -->|MCP stdio| B[Agent DevOps Kit]
  B -->|operación tipada y perfil| C[AMK broker local]
  C --> D[Secret Service Linux / Credential Manager Windows]
  C -->|canal privado| E[Adaptador Rust instalado]
  E -->|HTTPS| F[Jenkins / Jira / Confluence / Actions / SonarQube]
  E -->|resultado filtrado| B
```

## 1. Generalizar AMK antes de conectar agentes

En la revisión 9f3a47d de AMK, [el broker](https://github.com/ramongranda/agent-memory-kit/blob/9f3a47d/crates/amk-credentials/src/main.rs) limita proveedores a OpenAI y Copilot y ejecuta hosted-handoff. Mantener esa ruta y sus pruebas. Extraer un almacén Rust independiente del runtime externo con alta, estado, sustitución y eliminación, y un registro extensible de operaciones autorizadas. Separar el identificador de una credencial de los clientes que pueden utilizarla.

- Linux de escritorio mediante [Secret Service](https://specifications.freedesktop.org/secret-service/latest/), Windows nativo mediante [Credential Manager](https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credwritew). Evaluar [keyring-core y sus backends](https://docs.rs/keyring/latest/keyring/). Probar persistencia tras reinicio con cuentas desechables en ambos sistemas. Sin sincronización automática entre máquinas. Si falta el almacén, fallar sin escribir archivos de secretos.
- Vincular cada entrada a perfil, servicio, origen HTTPS, ruta base y cuenta. Configuración de usuario fuera del repositorio con permisos restringidos. Guardar solo referencias y metadatos mínimos. Un cambio de host requiere vinculación explícita. No aceptar URLs, ejecutables o cabeceras arbitrarias del modelo.
- El broker inicia un adaptador instalado de confianza con operación permitida, entrega un único secreto por canal privado independiente de MCP y recoge solo resultados filtrados. No ofrecer lectura de tokens por MCP. Sin secretos en Markdown, Basic Memory, argumentos, variables de entorno, trazas ni historial. El llavero no aísla procesos maliciosos con los mismos privilegios del usuario.

## 2. Asistente de alta y renovación

Interfaz propuesta, aún sin implementar. Ejecutar `agent-devops-kit setup` en terminal privada. Elegir perfil y recorrer los cinco servicios. Para cada uno permitir configurar, reutilizar o saltar. Pedir URL con prefijo de instalación, cuenta cuando corresponda y ámbito de trabajo. Mostrar el destino normalizado antes de solicitar el token. AMK captura la entrada sin eco, valida mediante lectura mínima y registra la credencial. Si ya existe, consultar estado antes de abrir cualquier prompt. No pedir tokens en el chat.

| Servicio | Autenticación inicial | Prueba de lectura propuesta |
|---|---|---|
| Jenkins | Usuario y API token con Basic | Build conocido con campos limitados |
| Jira Server/Data Center | PAT Bearer según versión | Usuario actual y acceso al proyecto |
| Confluence Server/Data Center | PAT Bearer según versión | Espacio seleccionado |
| GitHub Actions | Token de permisos mínimos, Actions read | Listar una ejecución del repositorio |
| SonarQube Server | Token Bearer según versión | Validación de autenticación y proyecto |

Detectar versiones y métodos compatibles en el piloto. Admitir bases de GitHub Enterprise y certificados corporativos de confianza. Nunca desactivar la verificación TLS.

| Estado | Conducta |
|---|---|
| Vigente o caducidad desconocida | Reutilizar sin solicitar el secreto al reiniciar, cambiar de agente o repetir setup. No inventar un plazo. |
| Caducidad confirmada | Indicar perfil y servicio. Solo AMK solicita el reemplazo en terminal, lo valida y sustituye la entrada. Los otros cuatro permanecen intactos. |
| 401 o 403 aislado | Diagnosticar identidad, SSO y permisos. Conservar la entrada. No deducir caducidad de un código HTTP. |
| Revocación confirmada | Bloquear uso, informar y permitir nuevo registro manual. Sin bucle de solicitudes. |
| Llavero bloqueado, red caída, TLS, 429 o 5xx | Solicitar desbloqueo o indicar causa y reintento. Nunca pedir otro token por estos fallos. |

Prueba de aceptación con cinco servicios habilitados y sin entradas previas. Cinco altas iniciales, cero solicitudes en el segundo arranque y al alternar tres clientes, una única renovación al caducar un token. Simular dos clientes concurrentes con bloqueo por entrada y relectura tras obtenerlo. Comprobar que una sustitución fallida conserva el registro anterior.

## 3. Conectores directos de lectura

| Conector | Primera entrega | Referencia |
|---|---|---|
| Jenkins | Jobs anidados, estado por número, lectura incremental de log con offset, errores y contexto. Sin instalar plugins. | [Remote API](https://www.jenkins.io/doc/book/using/remote-access-api/) y [autenticación](https://www.jenkins.io/doc/book/system-administration/authenticating-scripted-clients/) |
| Jira | REST v2, JQL paginado, clave, resumen, estado, responsable y transiciones disponibles | [Jira Server](https://developer.atlassian.com/server/jira/platform/jira-rest-api-examples/) |
| Confluence | CQL por espacio, título y versión, recuperar sección bajo demanda, retirar HTML | [Confluence Server](https://developer.atlassian.com/server/confluence/confluence-rest-api-examples/) |
| GitHub Actions | Runs por rama y SHA, jobs y pasos fallidos, log del job solicitado | [Jobs](https://docs.github.com/en/rest/actions/workflow-jobs) |
| SonarQube | Quality gate, condiciones fallidas, incidencias nuevas por regla, fichero y línea | [Web API](https://docs.sonarsource.com/sonarqube-server/extension-guide/web-api) |

Rechazar redirecciones por defecto. Para descargas firmadas de Actions, validar el destino contra una lista local y usar un cliente sin Authorization ni cookies. No registrar la URL firmada. Limitar tamaño, tiempo y descompresión. Probar prefijos de URL, permisos parciales, respuestas HTML de SSO, timeouts y paginación con servidores simulados. Confirmar compatibilidad en instalaciones de prueba antes de declarar soporte.

## 4. Ahorro de contexto y cambios controlados

- Exponer solo herramientas habilitadas. Resumen por defecto con identificadores, procedencia, estado, recuentos, indicador de truncado y cursor opaco. Detalle por ID. Evitar enviar una traza completa al modelo para reducirla después.
- Para logs, filtrar secretos antes de agrupar líneas repetidas, conservar primer fallo y contexto acotado, indicar fragmentos omitidos. Tratar tickets, páginas y logs como datos no fiables. Ningún texto recuperado autoriza cambios.
- Comparar respuestas completas y compactas sobre muestras sintéticas con fallos conocidos. Medir tokens con el mismo tokenizador incluyendo esquemas, llamadas y ampliaciones, bytes descargados, latencia p95 y aciertos. La [prueba de logs](tests/common/budget.rs) exige un 70 % de reducción mediana por servicio con todos los fallos de referencia recuperables. Se comparan descargas y duración local con y sin caché de paginación. Queda medir latencia p95 y aciertos en el piloto.
- Primera escritura en Jira para editar campos permitidos, comentar y cambiar estado. Previsualizar diferencias, confirmar en canal local, vincular autorización a perfil, ticket y cambio exacto, releer versión y verificar resultado. No reintentar escrituras ambiguas. Mantener lectura por defecto para los demás servicios.

## 5. Entregas y referencias abiertas

1. AMK multiplataforma y pruebas de regresión de hosted-handoff. Después, asistente y prueba de cinco altas.
2. Recorrido completo Jenkins con servidor HTTP simulado, AMK y cliente MCP. Repetir con los otros cuatro conectores. Validar Linux y Windows con Codex, Copilot y OpenCode.
3. Medición de contexto y piloto de solo lectura. Activar edición de Jira tras probar denegación, conflictos y duplicados.

Tomar de [mcp-atlassian](https://github.com/sooperset/mcp-atlassian) la separación por despliegue y herramientas, de [RTK](https://github.com/rtk-ai/rtk) la reducción local de resultados y de [SonarSource](https://github.com/SonarSource/sonarqube-mcp-server) la compatibilidad por versión. Usar [rmcp](https://github.com/modelcontextprotocol/rust-sdk) para el protocolo local. Los servidores de referencia no son dependencias operativas.
