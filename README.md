# Agent DevOps Kit

Puente local en Rust para clientes MCP por stdio. Accede directamente por HTTPS a Jenkins, Jira y Confluence Server/Data Center, GitHub Actions y SonarQube Server. No requiere instalar MCP en los servidores.

**Al actualizar a 0.3.0**, Jira y Confluence quedan en modo de solo lectura hasta configurar los [permisos por perfil](#permisos-de-escritura-por-perfil).

## Ecosistema Agent

Agent es una familia de proyectos para agentes de desarrollo. Elige los componentes que necesites.

| Proyecto | Función |
| --- | --- |
| [Agent Memory Kit](https://github.com/ramongranda/agent-memory-kit) | Comparte memoria Markdown entre agentes y gestiona credenciales locales. |
| [SkyVektor](https://github.com/ramongranda/skyvektor) | Prueba flujos de escritorio en un simulador y compara ejecuciones. |
| [Agent Memory Studio](https://github.com/ramongranda/agent-memory-studio) | Consulta la actividad de Agent en la web, Windows, Linux y macOS. Vincula Android o iOS para recibir informes en directo y responder a solicitudes concretas. |
| [Agent DevOps Kit](https://github.com/ramongranda/agent-devops-kit) **(este repositorio)** | Conecta agentes con Jenkins, Jira, Confluence, GitHub Actions y SonarQube mediante MCP. |
| [Agent Model Router](https://github.com/ramongranda/agent-model-router) | Enrutador local zero-config en Rust con autodescubrimiento y evaluación de 16 tipos de tareas entre todos los proveedores conectados. |

DevOps Kit reutiliza [AMK Vault](https://github.com/ramongranda/agent-memory-kit/tree/main/crates/amk-vault) para las credenciales y puede guardar copias Markdown en el almacén de AMK. Studio, SkyVektor y Model Router se instalan por separado.

## Instalación

Descargar desde [GitHub Releases](https://github.com/ramongranda/agent-devops-kit/releases) el binario x86-64 del sistema operativo y el archivo `SHA256SUMS` de la misma versión. Abrir una terminal privada en la carpeta de descarga. No hace falta instalar Rust ni Cargo para ejecutar los binarios.

### Linux

Probado en Ubuntu 24.04 en CI. Se necesita Secret Service persistente y desbloqueado para guardar tokens. Para renderizar diagramas se recomienda instalar fuentes como DejaVu Sans.

```sh
grep '  agent-devops-kit-linux-x86_64$' SHA256SUMS | sha256sum --check - &&
  chmod +x ./agent-devops-kit-linux-x86_64 &&
  ./agent-devops-kit-linux-x86_64 install --dry-run &&
  ./agent-devops-kit-linux-x86_64 install
```

### Windows

Ejecutar en PowerShell. Las credenciales se guardan en Credential Manager.

```powershell
$file = 'agent-devops-kit-windows-x86_64.exe'
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash
if ((Get-Content -LiteralPath .\SHA256SUMS) -notcontains "$hash  $file") {
    throw 'La suma SHA-256 no coincide'
}
& ".\$file" install --dry-run
if ($LASTEXITCODE -eq 0) { & ".\$file" install }
```

El asistente muestra la ruta del ejecutable instalado. Usar esa ruta para los comandos de esta guía si `agent-devops-kit` no está en el PATH. Para consultar la versión, ejecutar con `--version`.

### Desde el código fuente

Con Rust estable y Cargo, ejecutar desde una terminal privada en la raíz del proyecto.

```sh
cargo install --locked --path .
agent-devops-kit install --dry-run
agent-devops-kit install
```

## Configuración

HTTPS usa Rustls con los certificados del sistema.

La simulación muestra las rutas y el número de archivos que cambiarían. En el asistente, responder `y` para cada cliente deseado, confirmar los cambios y aceptar la configuración de servicios con AMK. Reiniciar los clientes seleccionados. Si se omite la configuración de servicios, se puede ejecutar después con `agent-devops-kit setup`.

El instalador registra el servidor local `agent-devops-kit` por usuario. Usa una copia del ejecutable en `~/.local/share/agent-devops-kit/bin` en Linux (respeta `XDG_DATA_HOME`) o `%LOCALAPPDATA%\agent-devops-kit\bin` en Windows. Para actualizar el puente, consultar [Actualización](#actualización). La copia es común a todos los clientes. El instalador comprueba su huella SHA-256 antes de sustituirla.

| Cliente | Archivo predeterminado | Ubicación personalizada |
| --- | --- | --- |
| [Codex](https://developers.openai.com/codex/mcp/) | `~/.codex/config.toml` | `CODEX_HOME` |
| [Copilot CLI](https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-mcp-servers) | `~/.copilot/mcp-config.json` | `COPILOT_HOME` |
| [OpenCode](https://opencode.ai/docs/mcp-servers/) | `~/.config/opencode/opencode.json` o el `.jsonc` existente | `XDG_CONFIG_HOME` o archivo `OPENCODE_CONFIG` |

Usar rutas absolutas. Si existen los dos archivos de OpenCode, seleccionar uno con `OPENCODE_CONFIG`. Se conservan las entradas de otros servidores. Si ya hay una entrada distinta con el mismo nombre, se interrumpe la operación antes de escribir. Los tokens quedan en AMK.

Para automatizar el registro, elegir una de estas órdenes. Con clientes explícitos o `--all` se aplican los cambios sin pedir confirmación ni abrir el asistente de credenciales. Se puede añadir `--dry-run` a cualquiera. `unregister` retira el registro y conserva el ejecutable, las credenciales y las páginas locales.

```sh
agent-devops-kit install --all
agent-devops-kit install codex opencode
agent-devops-kit unregister copilot
```

### Servicios y credenciales

Responder `y` para activar cada servicio. Indicar la URL HTTPS de confianza con su ruta de instalación, por ejemplo `https://intranet.example.org/jira`. Para GitHub usar la base de la API, como `https://api.github.com` o `https://git.example.org/api/v3`. Jenkins pide el identificador de usuario y el API token. Los demás usan tokens Bearer. Utilizar cuentas de mínimo privilegio. La comprobación de identidad no garantiza acceso a todos los recursos.

[AMK Vault](https://github.com/ramongranda/agent-memory-kit/tree/3c2091fdbd6c137814af8b474fdb94d3e8161643/crates/amk-vault) captura el token sin eco. El asistente comprueba la identidad antes de guardarlo. Cada cliente local reutiliza la misma entrada con el mismo usuario del sistema y configuración. Los archivos JSON en el directorio de configuración de usuario bajo `agent-devops-kit` contienen la URL y el usuario de Jenkins. Cada perfil admite una cuenta por servicio. Cambiar de destino conserva la entrada anterior en el llavero.

Al repetir setup, pulsar Enter para reutilizar, escribir `edit` para cambiar el destino o `skip` para omitir la comprobación sin desactivar el servicio. Cuando se confirme la caducidad, ejecutar por ejemplo `agent-devops-kit renew jira`. Los identificadores son `jenkins`, `jira`, `confluence`, `github` y `sonar`. La renovación es manual. Los fallos de acceso no borran ni reemplazan tokens.

## Perfiles de entorno

Desde la versión 0.2.0, `default` conserva la configuración, las credenciales AMK, los borradores y las páginas de las versiones anteriores. Para crear otro perfil o modificarlo, ejecutar `setup` con el nombre delante del comando. Cada perfil puede apuntar a hosts distintos o usar tokens distintos para el mismo host y usuario.

```sh
agent-devops-kit --profile desarrollo setup
agent-devops-kit --profile preprod setup
agent-devops-kit --profile produccion setup
agent-devops-kit profile list
agent-devops-kit profile use desarrollo
agent-devops-kit profile current
agent-devops-kit --profile preprod doctor --json
agent-devops-kit --profile produccion renew jira
agent-devops-kit profile use default
```

El nombre debe empezar por una letra minúscula y admite hasta 32 caracteres ASCII entre minúsculas, dígitos, guiones y guiones bajos. Se excluyen los nombres de dispositivo reservados de Windows. `profile list` marca con un asterisco el perfil activo. `profile use` selecciona un perfil existente para los procesos nuevos del usuario. La opción `--profile` solo se aplica a la ejecución actual. Un servicio sin configurar en ese perfil queda deshabilitado.

**Reiniciar los clientes MCP tras cambiar el perfil activo.** Cada proceso conserva el entorno con el que arrancó. Para trabajar a la vez con dos entornos, se pueden configurar servidores stdio con nombres distintos y argumentos fijos, por ejemplo `["--profile", "desarrollo"]` y `["--profile", "preprod"]`. El instalador gestiona una entrada común sin argumentos. La instalación y la actualización del ejecutable son compartidas por todos los perfiles.

Los diagnósticos y las propuestas de Jira y Confluence indican el perfil. Para aprobar una propuesta de desarrollo, usar `agent-devops-kit --profile desarrollo approve ID`. Una aprobación desde otro perfil falla y deja disponible la propuesta original. Los archivos de configuración y borradores de perfiles adicionales se guardan en `agent-devops-kit/profiles/<perfil>/` dentro del directorio de configuración. Las copias Markdown y su historial utilizan `<perfil>-<sitio>` como carpeta del sitio. El vault sigue siendo compartido. Los perfiles separan los datos de trabajo del puente y los usuarios con acceso al mismo vault pueden leer todas sus páginas.

## Proyectos reutilizables

Desde v0.13.0 cada perfil tiene su propio catálogo local `projects.json`. Un alias como `demo` puede apuntar a recursos distintos en desarrollo y producción. Los hosts, las credenciales de AMK y los permisos siguen dependiendo del perfil. Usa los mismos criterios de nombre que para los perfiles.

```sh
agent-devops-kit project set demo --jenkins team/demo --github org/demo --branch main --jira ABC --confluence DOC --sonar org:demo
agent-devops-kit project list
agent-devops-kit project show demo
agent-devops-kit --profile desarrollo project set demo --jira ABC --confluence DOC
```

Solo la CLI modifica el catálogo. Cada `set` sustituye la asociación completa y requiere al menos un servicio. `agent-devops-kit project remove demo` elimina solo el alias local. Los agentes ven los cambios en la siguiente llamada.

| Herramienta MCP | Argumentos | Resultado |
| --- | --- | --- |
| `devops_project` | `{}` | Hasta 25 nombres del perfil activo |
| `devops_project` | `{"project":"demo"}` | Recursos asociados |
| `devops_project` | `{"project":"demo","view":"issues"}` | Hasta cinco incidencias sin resolver, por actualización reciente |
| `devops_project` | `{"project":"demo","view":"pages"}` | Hasta cinco referencias a páginas recientes del espacio |
| `devops_diagnose` | `{"project":"demo"}` | Último build de Jenkins, última ejecución de Actions y estado de SonarQube según los servicios asociados |
| `devops_diagnose` | `{"project":"demo","build":4,"run":9}` | Fija el número de build y el ID de ejecución de Actions de forma independiente |

Para paginar, pasa `next_start` como `start` en la misma consulta. Abre las páginas por ID para guardar su Markdown en AMK. La rama filtra la selección automática de Actions y la consulta de SonarQube. Jenkins usa la ruta exacta del job. Un ID de Actions explícito selecciona directamente esa ejecución en el repositorio.

El diagnóstico por alias requiere al menos una fuente de CI o SonarQube. Combina el alias con `lookup_jira: true` para buscar una clave inequívoca del proyecto Jira asociado. Con `jira_draft` se puede omitir la clave de proyecto del borrador. Una clave distinta se rechaza y la creación sigue requiriendo aprobación local. Para indicar recursos individuales, omite el alias.

### Descubrir recursos desde la terminal

Desde v0.14.0, al terminar `setup` puedes escribir un alias nuevo en `Discover project` o pulsar Enter para omitir el paso. Solo se consultan los servicios verificados en esa sesión. Si falla alguna verificación, puedes guardar un alias con los servicios que sí respondieron. En ese caso `setup` termina con error para avisar de la configuración incompleta. Si ya tienes las credenciales en AMK, puedes repetir el descubrimiento directamente para todos los servicios configurados en el perfil.

```sh
agent-devops-kit project discover demo
agent-devops-kit project show demo
agent-devops-kit --profile desarrollo project discover demo
```

El asistente muestra primero las coincidencias por nombre o identificador, sin distinguir mayúsculas. Por ejemplo, `demo` puede sugerir el job `team/demo`, el repositorio `org/demo` y el proyecto SonarQube `org:demo`. En Jira y Confluence se muestra también el nombre para reconocer claves distintas del alias.

- Pulsa Enter para aceptar una coincidencia exacta única entre los resultados consultados. Si hay varias o ninguna, Enter omite ese servicio. Puedes escribir un número, `skip`, `next` o `back` para elegir, omitir o recorrer los resultados de ocho en ocho.
- Si GitHub devuelve una rama predeterminada válida, puedes usarla para Actions y SonarQube u omitirla. Jenkins conserva la ruta del job.
- Revisa la selección y escribe `y` para crear el alias local. Cancelar conserva las credenciales que ya guardó `setup`. El descubrimiento nunca reemplaza un alias existente. Usa `project set` para sustituirlo.

Las consultas son de lectura y respetan los permisos de la cuenta. Cada respuesta admite hasta 512 KiB. Se consultan hasta tres páginas de 50 elementos para GitHub, Confluence y SonarQube, una lista de proyectos de Jira y hasta cuatro niveles de Jenkins. Si una página falla o tiene un formato inesperado, se descartan los resultados de ese servicio y puedes continuar con los demás. Si no seleccionas ningún recurso, el catálogo queda intacto. Para recursos fuera de esos límites usa `project set`.

## Permisos de escritura por perfil

**Cambio en 0.3.0.** Todos los perfiles sin política explícita, incluido `default` después de actualizar, empiezan en solo lectura. Para recuperar las propuestas con revisión humana en el perfil original, ejecutar `agent-devops-kit --profile default policy set approval` con el binario actualizado.

```sh
agent-devops-kit --profile produccion policy set read-only
agent-devops-kit --profile desarrollo policy set approval
agent-devops-kit --profile preprod policy set approval jira
agent-devops-kit --profile preprod policy set read-only confluence
agent-devops-kit --profile preprod policy show
```

Omitir el servicio aplica el modo a Jira y Confluence. Especificar un servicio conserva el modo del otro. Jenkins, GitHub Actions y SonarQube siguen ofreciendo solo consultas.

| Modo | Comportamiento |
| --- | --- |
| `read-only` | Permite consultas y mantiene las copias Markdown en AMK. Bloquea la creación de borradores y la aprobación de cambios pendientes |
| `approval` | Permite preparar propuestas. La edición de Jira y la publicación de páginas o adjuntos de Confluence requieren confirmación humana en la terminal y permisos en el servidor |

El comando `policy` solo está disponible en la CLI. El puente vuelve a comprobar los permisos antes de enviar cambios. Si pasan a solo lectura durante la revisión, el envío se cancela y el borrador abierto se consume. Si la aprobación ya estaba bloqueada al intentar abrirlo, el borrador sigue disponible hasta que caduque. Mientras se envía una modificación, el comando de cambio de política devuelve un error de bloqueo y se puede repetir al finalizar. Los cambios de política se aplican sin reiniciar procesos de la versión 0.3.0 o posterior.

La configuración se guarda en `policy.json` dentro del perfil. Un archivo inválido bloquea las escrituras y `doctor` informa del error. Se puede restablecer con `policy set read-only`. La política local es independiente de los permisos que comunica el servidor. Un proceso con acceso a la misma cuenta del sistema puede cambiarla o ejecutar versiones anteriores. Para producción, utilizar también credenciales de solo lectura y reiniciar los clientes después de actualizar el puente.

## Actualización

Desde la versión 0.1.2 se puede actualizar la copia del puente que comparten los clientes MCP. Cerrar los clientes antes de actualizar y volver a abrirlos al terminar. Usar la ruta que mostró `install` si el ejecutable no está en el PATH.

```sh
agent-devops-kit update --check
agent-devops-kit update
```

- `--check` consulta la última versión estable pública sin descargar el ejecutable ni cambiar archivos. Si aún no hay instalación, compara la versión del comando en ejecución.
- `update` requiere una instalación creada con `install`. Comprueba la huella local, descarga únicamente una versión posterior compatible con Linux x86-64 GNU o Windows x86-64 y valida el tamaño y las huellas SHA-256 de GitHub y del archivo `SHA256SUMS`. Estas comprobaciones dependen de la confianza en el repositorio de GitHub. No hay firma independiente.
- La actualización cambia el ejecutable del puente y su archivo `.sha256`. Conserva los registros MCP, la configuración, las credenciales AMK y las páginas Markdown. Si se ejecuta desde una descarga independiente o desde Cargo, esa copia mantiene su propia versión. Consultar `--version` en la ruta instalada.
- Si Windows mantiene bloqueado el archivo anterior, el comando indica qué archivo `.old` se puede retirar tras cerrar los procesos. Si la huella local no coincide, revisar la instalación antes de continuar.

**Para pasar de 0.1.0 o 0.1.1**, descargar y verificar el binario nuevo según la sección de instalación. En una instalación ya registrada basta con ejecutar el binario descargado con `update` en lugar de repetir `install`. El comando usa GitHub público por HTTPS sin leer ni enviar los tokens corporativos. No hay consultas automáticas al iniciar MCP.

## Diagnóstico

Desde la versión 0.1.1, ejecutar `doctor` en la misma sesión de usuario que el cliente. El diagnóstico general revisa las entradas del instalador en Codex, Copilot CLI y OpenCode y la presencia del ejecutable. No inicia los clientes. Si se indica un servicio, se limita a ese servicio.

```sh
agent-devops-kit doctor
agent-devops-kit doctor --json
agent-devops-kit doctor jira
agent-devops-kit doctor github --repo equipo/proyecto --json
```

El comando lee el llavero AMK, verifica la identidad por HTTPS y hace una consulta de lectura por servicio autenticado. Las comprobaciones de servicios se realizan en paralelo. No pide tokens, cambia credenciales ni escribe en los servicios o el almacén Markdown. Los informes omiten hosts, usuarios, credenciales y cuerpos de respuesta.

| Servicio | Alcance de la comprobación |
| --- | --- |
| Jenkins | Lectura de la API raíz, sin consultar jobs ni logs |
| Jira | Permisos generales de consulta, edición, comentarios y transiciones mediante [mypermissions](https://docs.atlassian.com/software/jira/docs/api/REST/9.12.0/#api/2/mypermissions). El acceso efectivo depende de la incidencia |
| Confluence | Listado de espacios y lectura del directorio Markdown de AMK |
| GitHub | Listado de repositorios o, con `--repo OWNER/REPO`, consulta de ejecuciones de Actions en ese repositorio |
| SonarQube | Acceso al buscador de incidencias |

Una lista vacía confirma que la consulta funciona. Los permisos sobre recursos individuales y las escrituras requieren comprobaciones independientes. En Jira, los permisos de modificación se muestran como `yes`, `no` o `unknown` y son opcionales.

La salida JSON incluye `profile`, la política local `policy`, `ok` y una lista `checks` con `name`, `status` y `detail`. El estado `skip` indica un cliente sin registrar o un servicio opcional sin configurar. El código de salida es 0 si las comprobaciones pasan y 1 si hay errores, falta el servicio solicitado o no hay ningún servicio configurado. Ante 401 revisar credenciales y SSO. Ante 403 revisar permisos y límites de la API. Ninguno demuestra por sí solo que el token haya caducado.

## Auditoría local

Desde la versión 0.4.0, el puente registra por perfil las llamadas a herramientas MCP al finalizar. También registra las operaciones de servicio desde la terminal, como configuración y renovación de credenciales, diagnósticos, cambios de política, preparación de Markdown y aprobaciones. Las consultas de auditoría se hacen desde la CLI y no generan eventos.

```sh
agent-devops-kit audit
agent-devops-kit --profile desarrollo audit --service jira --limit 10
agent-devops-kit audit --agent codex --json
agent-devops-kit audit --service confluence --summary --limit 100 --json
```

Por defecto se muestran los últimos 20 eventos en orden inverso de registro. Se puede ajustar el límite entre 1 y 500. Los filtros se aplican antes del límite y `--summary` resume esa misma selección. Los servicios son `jenkins`, `jira`, `confluence`, `github`, `sonar` y `local` para operaciones locales o sin servicio reconocido.

Cada evento contiene la fecha UTC, el perfil, el cliente, el servicio, la operación y el resultado. El nombre declarado por MCP se clasifica como `codex`, `copilot`, `opencode` u `other`. Es un dato declarado por el cliente, sin autenticar al usuario ni al modelo. Una propuesta del agente y una aprobación en terminal aparecen por separado. La segunda se atribuye a `cli`. El estado `uncertain` indica que se debe revisar el destino antes de reintentar una escritura. `published_archive_failed` indica que Confluence publicó la página y falló el archivado local.

Para MCP se estiman los tokens de los argumentos JSON compactos y del texto devuelto, dividiendo por cuatro los bytes UTF-8 de cada parte y redondeando hacia arriba. La cifra sirve para comparar volúmenes de datos. Excluye el resto de la conversación, el protocolo y las operaciones CLI. El recuento facturado depende del modelo y del cliente.

El registro omite argumentos, respuestas, mensajes de error, tokens de acceso, hosts, usuarios e identificadores de recursos. Se guarda junto a la configuración del perfil en `audit.jsonl`, con rotación a `audit.previous.jsonl` al superar 1 MiB. El proceso que ejecuta el puente puede modificar los archivos. Si falla el registro, el puente avisa por stderr y conserva el resultado original de la operación. Las operaciones interrumpidas antes de terminar pueden quedar sin registrar.

## Conexión MCP

Configurar cada cliente con transporte stdio, ruta absoluta al binario instalado y sin tokens. La ejecución sin argumentos inicia MCP. Ejemplos de argumentos para la herramienta `devops_read`, uno por llamada.

```json
{"request":{"service":"jenkins","job":"team/demo","build":3}}
{"request":{"service":"jira","issue":"ABC-1"}}
{"request":{"service":"confluence","page":7}}
{"request":{"service":"github","owner":"org","repo":"demo","run":9}}
{"request":{"service":"sonar","project":"demo"}}
```

Devuelve estado de build, resumen de incidencia, metadatos de página, estado de ejecución o quality gate, respectivamente. Se limitan los campos y el texto. La herramienta `preview_log` solo procesa muestras sintéticas aportadas por el cliente. No enviar logs reales.

### Diagnóstico de fallos

Usar `devops_diagnose` para reunir en una llamada MCP los datos de una ejecución conocida. Indicar al menos uno de `jenkins`, `github` o `sonar`. Se puede añadir la clave de una incidencia en `jira`. Elegir recursos que correspondan a la misma investigación. El puente consulta en paralelo los estados actuales y compara las revisiones disponibles.

```json
{
  "jenkins": {"job":"team/demo","build":4},
  "github": {"owner":"org","repo":"demo","run":9},
  "sonar": {"project":"demo","branch":"release/v1"},
  "jira": "ABC-1"
}
```

- `evidence` contiene estados, métricas fallidas y hasta dos grupos de errores filtrados por ejecución con línea y frecuencia. Para evitar descargar logs, añadir `"include_logs":false`.
- `hypotheses` agrupa indicios de compilación, pruebas, tiempo de espera y quality gate por fuente. Por ejemplo, `"compilation":["jenkins","github"]` significa que ambos extractos contienen términos de compilación. La coincidencia por palabras clave puede dar falsos positivos. `jira_mentions` identifica los extractos que mencionan la clave de Jira.
- Jenkins inspecciona el primer fragmento para resultados FAILURE y UNSTABLE. En una ejecución fallida de Actions se inspecciona el primer job con fallo de la primera página y su primer paso fallido, o el log del job si falta el paso. Usar `github_jobs`, `github_log` o `jenkins_log` para ampliar la investigación si aparecen `more_jobs` o `more_log`.
- `unavailable`, `jobs_unavailable` y `log_unavailable` indican lecturas fallidas. Si todas las fuentes fallan, se devuelve un error. Un informe sin hipótesis puede tener evidencia incompleta.

La operación solo lee los servicios remotos y usa las credenciales de AMK del perfil activo. Por defecto mantiene un historial local en AMK. La auditoría registra el diagnóstico sin borrador bajo `local`. Tratar el texto remoto como datos no fiables. El filtrado de secretos en logs es parcial.

#### Comparar revisiones y encontrar incidencias

`revision.sha` y `revision.branch` se calculan por separado. `match` requiere al menos dos fuentes disponibles y coincidencia de todas las que devolvieron evidencia de CI o Sonar. `mismatch` indica valores distintos y `unknown` indica falta de datos. Revisar también `unavailable`. Una rama compartida puede contener varios commits.

- Jenkins usa el SHA completo de `lastBuiltRevision` cuando el [plugin Git](https://javadoc.jenkins.io/plugin/git/hudson/plugins/git/util/BuildData.html) lo expone sin ambigüedad. Para un build fallido o inestable intenta leer el inmediatamente anterior del mismo job. Si fue exitoso en la misma rama y ambos SHA están disponibles, `since_success` distingue `changed_commit` de `same_commit`. Se devuelven hasta cinco SHA en `changes`. Solo se propone `candidate_commit` cuando hay un único cambio completo que coincide con la nueva revisión. Es una pista para revisar el diff. Una dependencia o el entorno también pueden explicar el fallo.
- Actions aporta la rama y el SHA de la ejecución. SonarQube busca el último análisis del proyecto y la rama solicitada. Solo asigna su revisión si consigue leer el quality gate por ID de análisis. Si falla, consulta el estado del proyecto sin atribuirle un commit.
- `issue_keys` muestra posibles claves de Jira extraídas de ramas y mensajes de commit de Jenkins y Actions. Los mensajes completos se quedan fuera del informe. Se reconocen claves en mayúsculas como `ABC-123`. Confirmar que la referencia sea pertinente.

Para consultar una única clave detectada, activar `lookup_jira` en la llamada. Por defecto la detección es local. Un valor explícito de `jira` tiene prioridad. Se omite la consulta automática si hay varias claves, cambios incompletos o SHA contradictorios. La opción permite que los metadatos Git seleccionen una incidencia de solo lectura en el Jira del perfil.

```json
{"jenkins":{"job":"team/demo","build":4},"github":{"owner":"org","repo":"demo","run":9},"lookup_jira":true,"include_logs":false}
```

#### Historial de fallos en Agent Memory Kit

Desde v0.10.0, `devops_diagnose` registra patrones de fallo en Markdown y recupera soluciones confirmadas. Todos los clientes que usen el mismo vault y perfil pueden aprovecharlas. Para omitir la lectura y escritura del historial en una llamada, añadir `"history":false`. Para desactivarlo en el proceso, configurar `ADK_DIAGNOSTIC_HISTORY=0` en el entorno del puente y reiniciar el cliente MCP.

Cuando hay evidencia suficiente, `history` incluye una entrada por servicio. Por ejemplo, una respuesta de Jenkins puede incluir este fragmento.

```json
{"history":{"jenkins":{"id":"jenkins-0123456789abcdef01234567","occurrences":2,"solution":"Regenerar las fuentes antes de compilar."}}}
```

Para registrar una solución que hayas comprobado, sustituye el ID del ejemplo por el de la respuesta en el mismo perfil.

```sh
agent-devops-kit resolve jenkins-0123456789abcdef01234567
```

Escribe una línea de hasta 480 bytes en el terminal y confirma con `yes`. El comando reemplaza la solución previa. Introduce `-` para retirarla. Evita credenciales y datos internos que no deban compartirse. El filtro de secretos es parcial. El puente nunca ejecuta la solución. Los agentes deben tratarla como una referencia que puede estar desactualizada.

- La huella distingue perfil, servidor, usuario configurado, servicio, recurso y rama disponible. Jenkins y Actions usan el estado y los extractos filtrados de hasta dos grupos de errores. Sin extractos se omite su historial. Sonar usa las métricas fallidas y requiere la revisión del análisis.
- Cada nota guarda las últimas 32 apariciones distintas con fecha UTC de observación y una huella por build, ejecución o revisión de Sonar. Consultar de nuevo el mismo fallo dentro de esa ventana no aumenta el contador. Una variación del texto puede generar otra huella. Dos causas distintas con el mismo síntoma pueden coincidir.
- Las notas están en `Projects/Agent DevOps Kit/Diagnostics/<perfil>/<id>.md` dentro del vault. El registro automático excluye logs, tokens, mensajes de commit y nombres de recursos en claro. La solución confirmada se guarda en texto legible. Limita el acceso al vault a usuarios de confianza.
- Una nota modificada fuera del puente, un bloqueo o un vault inaccesible pueden producir `unavailable:true` en la entrada. El diagnóstico continúa. Para conservar una edición manual, mueve la nota fuera de esa ruta antes de repetir la consulta. La suma de control detecta ediciones accidentales y no acredita la autoría.

### Caché y respuestas condicionales

Desde 0.5.0, `devops_read` y `confluence_page` admiten dos argumentos opcionales. En `devops_read` se incluyen al mismo nivel que `request`. Ejemplo para consultar el estado de una incidencia y repetir la consulta con la etiqueta recibida en la primera respuesta.

```json
{"request":{"service":"jira","issue":"ABC-1"},"max_age_seconds":10}
{"request":{"service":"jira","issue":"ABC-1"},"max_age_seconds":10,"if_none_match":"0123456789abcdef01234567"}
```

- `max_age_seconds` acepta enteros de 0 a 60. Cero solicita datos frescos e incluye un `etag`. Un valor positivo permite reutilizar datos durante ese intervalo. Si se reutilizan, `age_seconds` muestra su antigüedad en segundos completos.
- `if_none_match` acepta el `etag` devuelto para la misma consulta. Sustituir el valor del ejemplo por el recibido. Si el resultado visible coincide, el agente recibe `{"unchanged":true}` y, cuando corresponda, `age_seconds`. Conservar la etiqueta anterior mientras el resultado siga igual. Si cambia, se recibe el nuevo resultado con su etiqueta. Se comparan los campos devueltos por el puente. Los cambios en campos omitidos no alteran la etiqueta.

**Estados de Jenkins, Jira, GitHub Actions y SonarQube.** Por defecto, `devops_read` consulta el servidor. Con una antigüedad positiva, durante ese plazo se pueden ver estados anteriores a un cambio externo o una revocación de permisos. Para comprobar el estado actual usar `max_age_seconds: 0`. Tras enviar cambios a Jira, el puente invalida las entradas del perfil mediante una marca temporal local compartida entre procesos.

**Confluence.** El puente comprueba en cada lectura el acceso, la versión, el espacio y los antecesores. Si la versión coincide, puede reutilizar el cuerpo de la página durante 60 segundos por defecto. Esto evita descargar de nuevo el HTML al leer varias secciones. Una versión nueva exige descargar la página completa. Un fallo de validación interrumpe la lectura. La ruta y la copia Markdown en AMK se comprueban también al reutilizar contenido. Las macros dinámicas pueden cambiar sin incrementar la versión, por lo que conviene usar cero para volver a renderizarlas. Para leer una sección, `version` sigue siendo obligatorio.

La caché de cada proceso MCP admite hasta 32 entradas y 4 MiB de datos serializados. La clave interna distingue perfil, servicio, servidor, usuario, credencial y recurso. Las respuestas temporales se guardan en memoria. El archivo Markdown de AMK y su historial mantienen su funcionamiento habitual. Búsquedas, diagnósticos, borradores y aprobaciones consultan siempre sus fuentes habituales.

## Confluence Server y Data Center

### Copias Markdown en Agent Memory Kit

El puente escribe directamente desde Rust en el almacén Markdown de AMK. Para elegir una carpeta existente, configurar `AMK_VAULT` con su ruta absoluta en el cliente y la terminal. Si se omite, se busca el proyecto local `global` en la configuración de Basic Memory y, en su ausencia, se utiliza `~/Obsidian/SharedAgentMemory`. La carpeta debe existir. Si se usa Basic Memory, su indexación de cambios externos puede tardar en reflejar las nuevas notas.

El puente replica bajo `Projects/Confluence/<sitio>/` el nombre del espacio, los títulos de todos los antecesores en orden y la página como archivo Markdown. Cada sitio se identifica con un código derivado del host y de la ruta base. Por ejemplo, si se abren «Operaciones» y su hija «Despliegue», se obtiene el siguiente árbol.

```text
Ingeniería/
└── Plataforma/
    ├── Operaciones.md
    └── Operaciones/
        └── Despliegue.md
```

Solo las páginas utilizadas tienen archivo propio. Los antecesores que sirven de ruta se representan con carpetas. Los títulos incompatibles con el sistema de archivos se normalizan y llevan el ID para distinguirlos. Un cambio de ubicación se detecta al volver a acceder a cada página. Si se edita un antecesor, sus descendientes se actualizan cuando se vuelven a consultar. No se sincronizan espacios completos ni se eliminan copias al borrar páginas remotas.

La escritura utiliza un archivo temporal y un bloqueo compartido por los procesos del puente. Al obtener una versión nueva, se comprueba el contenido anterior y se conserva en `Projects/Confluence History/<sitio>/<id>/v<versión>.md`. La nota contiene un enlace al original y conserva el Markdown fuente, incluidos los bloques Mermaid, cuando se publica desde el puente. La edición manual del archivo local no publica cambios en Confluence.

Las búsquedas CQL devuelven metadatos. Abrir una página, incluso mediante `devops_read`, guarda su contenido completo en la memoria compartida. Los permisos de Confluence no se replican en AMK. Limitar la cuenta a contenido apto para los usuarios y agentes de ese proyecto. Eliminar las notas correspondientes para retirar una copia. Volver a abrir la página puede recrearla.

Para buscar con `confluence_search`, usar entre 1 y 25 resultados y pasar `next_start` como nuevo `start`.

```json
{"cql":"type=page AND space=DOC AND title ~ \"Guía\"","limit":5}
```

Para leer con `confluence_page`, pedir primero el índice con `{"page":7}`. Elegir la sección y la versión recibidas. La sección 0 es la introducción. Cada sección termina en el siguiente encabezado, incluso si es un subtítulo.

```json
{"page":7,"version":8,"section":2,"chars":1500}
```

Usar `next_start` en `start` para continuar. El límite por fragmento es de 6000 caracteres. El puente descarga la vista HTML en cada llamada y envía al modelo solo lo solicitado. El límite HTTP es de 512 KiB por respuesta. La conversión de páginas externas a Markdown puede perder macros y formato.

### Crear o modificar desde un archivo

Activar el modo `approval` de Confluence en el perfil elegido con `agent-devops-kit policy set approval confluence`.

Preparar un archivo UTF-8 de hasta 64 KiB. Por ejemplo, `guia.md` puede contener lo siguiente.

````markdown
# Despliegue

El equipo revisa la compilación antes de publicar.

```mermaid
flowchart LR
    A[Compilar] --> B[Revisar]
    B --> C[Publicar]
```
````

Elegir una sola de estas operaciones. Para crear, el último argumento es el ID opcional de la página padre. Para anexar o reemplazar se indica el ID y la versión actual.

```sh
agent-devops-kit confluence-draft guia.md create DOC "Guía de despliegue" 7
agent-devops-kit confluence-draft guia.md append 7 8
agent-devops-kit confluence-draft guia.md replace 7 8
```

El agente también puede preparar una propuesta desde texto con `confluence_preview`.

```json
{"target":{"action":"append","page":7,"version":8},"markdown":"## Revisión\n\nValidar el resultado."}
```

Para crear usar `{"action":"create","space":"DOC","title":"Guía","parent":7}` en `target`. Para sustituir el cuerpo completo, incluidas las macros, usar `replace`. Con `append` se conserva el cuerpo original en formato de almacenamiento.

Revisar el borrador mediante `agent-devops-kit approve ID`, usando el `approval_id` obtenido. Confirmar con `PUBLISH` en la terminal. Los borradores son de un uso, se guardan en texto local bajo `confluence-drafts` y caducan en diez minutos. Una versión obsoleta bloquea la edición.

Los bloques Mermaid se convierten localmente a PNG con Rust y se adjuntan a la página. No requieren un complemento en Confluence. Se admiten hasta ocho diagramas de 8 KiB, 150 líneas y 4096 píxeles por lado. El motor local cubre un subconjunto de Mermaid. Se rechazan HTML crudo, imágenes externas y enlaces distintos de HTTPS o anclas.

La creación con diagramas necesita primero una página temporal para obtener su ID. La subida de adjuntos, la actualización de la página y el guardado en AMK son operaciones separadas. Un fallo puede dejar una página parcial o adjuntos sin usar. Revisar el estado antes de reintentar. Si solo falla AMK, recuperar la página por ID sin repetir la publicación. Conservar el archivo original para no perder la fuente Mermaid.

## Jira Server y Data Center

La herramienta `jira_search` acepta JQL y devuelve clave, resumen, estado y responsable. Por defecto devuelve diez incidencias y admite entre una y 25. Para continuar, usar `next_start` como nuevo `start`. Evitar datos sensibles en el filtro porque la búsqueda usa una URL GET.

```json
{"jql":"project = ABC AND resolution = Unresolved ORDER BY updated DESC","start":0,"limit":5}
```

Para consultar las transiciones disponibles, llamar a `jira_transitions` con `{"issue":"ABC-1"}`. Usar el ID de la transición, que puede diferir del ID del estado de destino.

### Descubrir proyectos y campos de creación

Desde v0.12.0, la herramienta MCP de lectura `jira_metadata` consulta los metadatos visibles para la cuenta de AMK. Cada línea del ejemplo es una llamada independiente. Se puede empezar directamente por el proyecto conocido.

```jsonl
{}
{"project":"ABC"}
{"project":"ABC","issue_type":"Bug"}
{"project":"ABC","issue_type":"Bug","field":"customfield_123"}
```

Las respuestas enumeran proyectos, tipos, campos de creación y opciones del campo, respectivamente. Pasar `next_start` en `start` para avanzar en páginas de 20. Los campos obligatorios aparecen primero y se muestran hasta tres opciones por campo. Consultar el campo por ID para ver más. La visibilidad del proyecto no garantiza permiso de creación. Los nombres de tipos deben coincidir exactamente con los de Jira.

- `required` indica obligatoriedad. Cuando `default` es verdadero se puede dejar que Jira aplique el valor predeterminado.
- `managed` identifica los campos que prepara el puente. `writable` indica si se admite proporcionar un valor adicional mediante `jira_draft.fields`.
- Se admiten campos `customfield_N`, prioridad, componentes, versiones afectadas y de corrección, entorno y fecha de vencimiento si aparecen en la pantalla de alta. Usar valores JSON de tipo texto, número, booleano, fecha ISO o fecha y hora con zona según el esquema. Las opciones, prioridades, componentes y versiones se indican con `{"id":"22"}`. Para una lista, usar un array de hasta 50 elementos. Se aceptan hasta 32 campos adicionales con un máximo conjunto de 16 KiB.
- No se admiten subtareas, selectores en cascada ni campos de usuario. Los campos con autocompletado pueden carecer de opciones enumeradas. El puente no sigue URLs recibidas de los campos.

Ejemplo de llamada a `devops_diagnose` después de identificar una región obligatoria en el proyecto.

```json
{
  "github": {"owner":"org","repo":"demo","run":9},
  "jira_draft": {
    "project":"ABC",
    "issue_type":"Bug",
    "fields":{"customfield_123":{"id":"22"}}
  }
}
```

Si `jira_draft.field_problems` contiene errores, corregir los campos y repetir el diagnóstico. No se guarda un borrador hasta que pasen las comprobaciones. La aprobación vuelve a consultar los metadatos y comprueba los nombres y opciones seleccionados. Regenerar los borradores de creación pendientes de versiones anteriores. Tras el alta se releen los campos enviados.

La consulta utiliza [la API de creación de Data Center](https://developer.atlassian.com/server/jira/platform/rest/v11000/api-group-issue/) y prueba [el formato anterior de Jira Server](https://developer.atlassian.com/server/jira/platform/jira-rest-api-examples/) si la ruta devuelve 404. Un 401 o 403 se comunica directamente. Se aplican límites de 512 KiB por respuesta HTTP y 20 páginas o 2 MiB acumulados por listado de metadatos. En instalaciones grandes se puede evitar el listado general indicando el proyecto.

### Crear una incidencia a partir de un fallo

Desde v0.11.0, `devops_diagnose` acepta `jira_draft` para preparar un borrador local. Elige el perfil y activa `agent-devops-kit policy set approval jira` en la terminal. Indica la clave del proyecto y el nombre exacto de un tipo de incidencia de tu Jira Server o Data Center.

```json
{
  "jenkins": {"job":"team/demo","build":4},
  "github": {"owner":"org","repo":"demo","run":9},
  "sonar": {"project":"demo","branch":"release/v1"},
  "jira_draft": {"project":"ABC","issue_type":"Bug"}
}
```

1. El puente exige un fallo observado y rechaza revisiones contradictorias. Genera el resumen y la descripción con los recursos afectados, ramas, commits, métricas fallidas, extractos filtrados, hipótesis, recurrencias y soluciones de AMK que estén disponibles. Usa `"history":false` para excluir el historial y `"include_logs":false` para omitir logs. Los fallos de Sonar requieren el SHA del análisis.
2. Una búsqueda JQL comprueba las incidencias sin resolución del proyecto que comparten alguna etiqueta de ejecución o patrón de fallo. Si encuentra coincidencias, devuelve hasta cinco claves en `jira_draft.duplicates` y omite el borrador. Sin coincidencias, devuelve los campos en `jira_draft.preview` y un `jira_draft.approval_id` de un solo uso, válido durante diez minutos.
3. Ejecuta `agent-devops-kit approve ID` en el mismo perfil. Revisa destino, cuenta y contenido antes de escribir `CREATE ABC`, sustituyendo ABC por tu proyecto. Los extractos y las soluciones pueden contener información interna y marcado de Jira. El filtrado de secretos es parcial.
4. El puente vuelve a comprobar política, destino, cuenta, caducidad y duplicados. Envía una sola solicitud de creación y relee la incidencia para verificar los campos. Si el resultado es incierto, consulta Jira antes de reintentar.

El proyecto debe permitir [crear incidencias mediante REST](https://developer.atlassian.com/server/jira/platform/jira-rest-api-examples/) con los campos de proyecto, tipo, resumen, descripción y etiquetas. Los validadores del flujo de trabajo pueden imponer restricciones adicionales. El detector depende de las etiquetas `adk-*`, la visibilidad de la cuenta y la actualización del índice de Jira. Las incidencias manuales sin esas etiquetas o las creadas simultáneamente desde otros equipos pueden pasar inadvertidas. La auditoría clasifica las llamadas con `jira_draft` bajo `jira`.

### Cambios con revisión local

Activar el modo `approval` de Jira en el perfil elegido con `agent-devops-kit policy set approval jira`.

`jira_preview` prepara una propuesta por llamada. El cliente recibe el destino, la cuenta, los valores anteriores y nuevos y un identificador de aprobación. Ejemplos independientes en formato JSON Lines.

```jsonl
{"issue":"ABC-1","change":{"action":"edit","summary":"Actualizar índice","description":"Revisar el índice al publicar"}}
{"issue":"ABC-1","change":{"action":"comment","body":"Validado en pruebas"}}
{"issue":"ABC-1","change":{"action":"transition","id":"31"}}
```

MCP no ofrece una operación de envío. La persona responsable puede ejecutar `agent-devops-kit approve ID` en su terminal, sustituyendo ID por `approval_id`. Revisar el host, la cuenta y el cambio completo antes de escribir la clave de la tarea. Otra respuesta cancela la propuesta. Cada intento consume el borrador, que caduca en diez minutos. Los borradores incluyen el contenido propuesto en texto local bajo `jira-drafts` en el directorio de configuración. Se eliminan al consumirlos y se limpian los caducados al preparar otra propuesta.

El puente vuelve a comprobar la tarea tras la confirmación. Existe una pequeña ventana de concurrencia entre la última lectura y la escritura. Ante un resultado incierto, consultar Jira antes de preparar otra propuesta. Las transiciones que requieran campos adicionales pueden ser rechazadas. Las cuentas necesitan los permisos de Jira correspondientes.

La confirmación interactiva evita escrituras mediante MCP, pero un proceso con acceso a una terminal bajo la misma cuenta podría automatizarla. Para una separación estricta, limitar la cuenta de Jira a lectura o aislar al agente del entorno de aprobación.

## SonarQube Server

Las herramientas consultan análisis existentes con el token de lectura configurado en AMK. Usar la clave del proyecto en `component`. Para consultar una rama, añadir `branch` si la edición del servidor lo permite. Omitirla para la rama principal.

1. Consultar el Quality Gate con `devops_read`. La respuesta indica el estado y las métricas que incumplen el umbral.

   ```json
   {"request":{"service":"sonar","project":"demo","branch":"release/v1"}}
   ```

2. Pedir a `sonar_metrics` un resumen del proyecto o de un archivo. Usar `new_code` para restringir la consulta al período de código nuevo definido en SonarQube.

   ```json
   {"component":"demo","branch":"release/v1","new_code":true}
   ```

3. Buscar el archivo con `sonar_files`. El filtro opcional `query` requiere al menos tres caracteres. Cada resultado contiene la ruta, las métricas disponibles y la clave exacta de componente.

   ```json
   {"component":"demo","branch":"release/v1","query":"lib.rs"}
   ```

4. Pasar la clave devuelta a `sonar_issues` para listar incidencias sin resolver. Se puede filtrar por `rule` y por `kind` con los valores `bug`, `vulnerability` o `code_smell`. Los mensajes se limitan a 180 caracteres. Se omiten los flujos detallados.

   ```json
   {"component":"demo:src/lib.rs","branch":"release/v1","kind":"code_smell","rule":"rust:S100"}
   ```

Las listas de archivos e incidencias devuelven diez registros por página. Repetir la consulta con `page` igual a `next_page` hasta recibir `null`.

Se usa el modo estándar por defecto. Añadir `"mqr":true` a las tres herramientas `sonar_*` para usar las métricas Multi-Quality Rule. En ese modo, los filtros anteriores corresponden a impactos de fiabilidad, seguridad y mantenibilidad, respectivamente. Una incidencia puede tener varios impactos. Los puntos críticos de seguridad (Security Hotspots) se gestionan por separado y quedan fuera de estas consultas.

Los valores conservan la representación textual de la [Web API de SonarQube](https://docs.sonarsource.com/sonarqube-server/extension-guide/web-api). La cobertura y la densidad de duplicación se expresan en porcentaje, la deuda técnica en minutos y las líneas duplicadas o sin cobertura en unidades. En `sonar_metrics`, `missing` identifica las [métricas](https://docs.sonarsource.com/sonarqube-server/user-guide/code-metrics/metrics-definition) que no devolvió el servidor. Un valor ausente no equivale a cero. La disponibilidad de filtros y métricas depende de la versión y edición instaladas.

## GitHub Actions

Configurar `github` con acceso de lectura a Actions en los repositorios necesarios. La base admite GitHub Enterprise con prefijo de instalación. Para investigar un fallo, usar estas herramientas MCP en orden.

1. `github_runs` busca ejecuciones. Los filtros `branch` y `head_sha` son opcionales. El SHA debe tener 40 dígitos hexadecimales.

   ```json
   {"owner":"org","repo":"demo","branch":"release/v1"}
   ```

2. `github_jobs` recibe un ID de ejecución y devuelve los jobs con sus pasos fallidos. Se muestran hasta ocho pasos por job. Si `more_failures` es verdadero, consultar el log del job completo.

   ```json
   {"owner":"org","repo":"demo","run":9,"failures_only":true}
   ```

3. `github_log` descarga y resume el log de un paso. Para leer todo el job o si la instalación no admite [logs por paso](https://docs.github.com/en/rest/actions/workflow-jobs), omitir `step`.

   ```json
   {"owner":"org","repo":"demo","job":22,"step":2,"context":true}
   ```

Las listas usan páginas de diez registros. Continuar con `page` igual a `next_page`, incluso si el filtro de fallos dejó vacía la página actual. Los logs usan los filtros y límites de Jenkins, incluidos `contains`, `context` y `skip`. La agrupación ignora marcas de tiempo UTC al comienzo de las líneas. Se admiten descargas de hasta 8 MiB. El filtrado de secretos es parcial.

El puente admite una única redirección HTTPS para descargar el archivo firmado. La segunda solicitud no envía el token, cookies ni la cabecera Referer. Se acepta el origen de la API. Para `api.github.com` también se aceptan subdominios de `blob.core.windows.net` y `actions.githubusercontent.com` por el puerto estándar. Si GitHub Enterprise usa otro almacenamiento, configurar `ADK_ACTIONS_LOG_ORIGINS` en el entorno del servidor MCP con los orígenes HTTPS de confianza separados por comas, por ejemplo `https://files.example.org,https://logs.example.org:8443`. No incluir rutas, credenciales ni enlaces firmados.

## Consola de Jenkins

Usar la herramienta MCP `jenkins_log` con un build concreto. Ejemplo para localizar fallos con una línea de contexto a cada lado.

```json
{"job":"team/demo","build":3,"context":true}
```

Por defecto busca error, fail, exception, fatal y panic. Para buscar otro texto, añadir `"contains":"timeout"` (literal, sin distinguir mayúsculas ASCII). La respuesta agrupa líneas repetidas e indica su frecuencia y la posición de la primera aparición dentro del fragmento. Los números de línea comienzan en 1 en cada fragmento.

1. Mientras `next_skip` tenga valor, repetir la llamada con ese valor en `skip` y mantener `start` y el filtro. Cada página devuelve hasta seis grupos por fragmento.
2. Si `more_data` es verdadero, usar `next_start` como nuevo `start` y reiniciar `skip` en cero. Esperar antes de repetir si el desplazamiento no cambió. El proceso conserva los últimos 128 desplazamientos emitidos para builds en curso. Al reiniciar, comenzar en cero.
3. Si `truncated` es verdadero se alcanzó el límite de 4096 grupos distintos. Acotar la búsqueda con `contains` antes de avanzar.

El filtro reconoce identificadores de Git de 40 o 64 dígitos hexadecimales con contexto de revisión, como `commit` o `GITHUB_SHA=`, rutas absolutas de compilación con varios componentes cortos y mensajes como `SyntaxError: unexpected token`. Una cadena hexadecimal larga sin contexto sigue oculta. Si la misma línea contiene la credencial configurada u otro indicio de secreto, se oculta entera. El historial aplica estas comprobaciones también a las soluciones. El filtrado es heurístico y conviene evitar que los secretos lleguen al log.

En Jenkins y GitHub Actions, `redacted_lines` cuenta las líneas ocultas por posibles secretos y `oversized_lines` las descartadas por longitud. Solo aparecen cuando superan cero. Se refieren al fragmento analizado y se repiten al paginar con `skip`. No sumarlos entre páginas del mismo fragmento. Los marcadores de omisión se conservan en el contexto y se excluyen de la búsqueda.

El puente rechaza respuestas de más de 8 MiB y espera texto UTF-8. Omite líneas de más de 8192 bytes y acorta cada extracto a 240 bytes. Oculta líneas con el token configurado o indicios de secretos antes de buscar. Este filtro puede ocultar coincidencias y dejar pasar datos sensibles. Mantener el enmascarado de credenciales en Jenkins y habilitar solo builds aptos para compartir con el cliente de IA.

### Paginación de logs en memoria

`jenkins_log` y `github_log` consultan el servidor al empezar (`skip: 0`). Para continuar, enviar el valor de `next_skip` en `skip` manteniendo el recurso, el filtro y `context`. El puente reutiliza los grupos filtrados hasta 30 segundos por defecto. En Jenkins, empezar cada fragmento nuevo con `start` igual al último `next_start` y `skip: 0` para recoger las líneas nuevas.

- `max_age_seconds` acepta de 0 a 60 y se aplica en cada llamada. Usar cero en todas las páginas para desactivar la caché. Si la respuesta incluye `age_seconds`, se reutilizaron datos de esa antigüedad. Los cambios de contenido o permisos en el servidor pueden tardar ese intervalo en reflejarse.
- Cada llamada lee la credencial de AMK. La clave distingue también el fragmento de Jenkins o el job y paso de Actions, el filtro y el contexto. Al refrescar la consulta se descarta la entrada anterior, incluso si falla la descarga.
- Solo se guardan resúmenes filtrados de varias páginas de hasta 1 MiB por entrada dentro del límite compartido de 4 MiB del proceso. El log original y las URL firmadas quedan fuera de la caché. Si la entrada caduca, se expulsa o es demasiado grande, se vuelve a descargar el fragmento. En un log que cambia se puede reiniciar con `skip: 0`.

## Límites del prototipo

El proceso local carga credenciales mediante la biblioteca AMK. Los clientes conectados pueden consultar los recursos que permitan esas cuentas mediante las operaciones expuestas. Usar solo clientes de confianza. Los datos devueltos pueden incluir texto sensible o instrucciones maliciosas. GitHub Actions prueba los binarios en Linux y Windows. Falta validar las instalaciones corporativas. El aislamiento del broker en otro proceso y la detección automática de caducidad siguen en el [plan](PLAN.md).

## Validación

```sh
cargo test --locked
cargo build --locked
```

La prueba MCP por stdio se ejecuta con `cargo test`. En Linux, la siguiente prueba adicional utiliza un servidor HTTPS local, un directorio temporal y un llavero desechable. Requiere los servicios del sistema `dbus-run-session` y `gnome-keyring-daemon`.

```sh
cargo test --locked --test desktop -- --ignored
```

### Medición de tokens en logs

La prueba de escritorio ejecuta [seis casos sintéticos](tests/common/budget.rs) mediante MCP y HTTPS local. Cada log contiene 2000 líneas con 40 errores repartidos entre 1, 8 o 19 mensajes distintos. Se verifica el texto, la primera línea y el recuento de cada fallo. La prueba exige una reducción mediana de al menos el 70 % por servicio.

| Servicio | Tokens del log completo | 1 grupo | 8 grupos | 19 grupos | Reducción mediana |
|---|---:|---:|---:|---:|---:|
| Jenkins | 16 900 | 367 | 716 | 1300 | 95,8 % |
| GitHub Actions | 48 900 | 363 | 708 | 1284 | 98,6 % |

Resultados locales de v0.7.0 con `o200k_base` mediante `tiktoken-rs`, dependencia exclusiva de pruebas en Linux. Se compara el texto completo con la suma del esquema de la herramienta utilizada una vez, los parámetros de cada llamada y sus resultados MCP serializados en JSON con contexto. Se recorren todas las páginas (1, 2 y 4 llamadas). GitHub Actions incluye marcas de tiempo en el original. Se excluyen el envoltorio JSON-RPC, las demás herramientas y la conversación. La reducción depende del contenido y del tokenizador. La tabla mide contexto y no estima facturación.

La prueba también compara los resultados con la caché desactivada. Con 19 grupos, las cuatro páginas requieren una sola descarga por servicio. Se evitan 222 393 bytes de cuerpo HTTP en Jenkins y 378 393 en Actions (75 % en ambos casos). Se excluyen cabeceras y TLS. Los tiempos locales se imprimen como referencia.

## Publicar una versión

El flujo de GitHub Actions compila y prueba los dos binarios en cada PR, cambio en `main` o ejecución manual. Estas ejecuciones dejan artefactos durante siete días. Para publicar, actualizar la versión en `Cargo.toml` y `Cargo.lock`, comprobar la CI y subir una etiqueta `vX.Y.Z` del commit verificado. Solo la subida de una etiqueta coincidente activa la publicación tras las pruebas de ambas plataformas. Se generan dos ejecutables y un archivo `SHA256SUMS`.
