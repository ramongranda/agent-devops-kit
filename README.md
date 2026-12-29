# Agent DevOps Kit

Puente local en Rust para clientes MCP por stdio. Accede directamente por HTTPS a Jenkins, Jira y Confluence Server/Data Center, GitHub Actions y SonarQube Server. No requiere instalar MCP en los servidores.

## Configuración

Con Rust estable y las dependencias nativas de TLS, ejecutar desde una terminal privada en la raíz del proyecto. En Linux se requiere una sesión de escritorio con Secret Service persistente y desbloqueado. En Windows se usa Credential Manager.

```sh
cargo install --locked --path .
agent-devops-kit setup
```

Responder `y` para activar cada servicio. Indicar la URL HTTPS de confianza con su ruta de instalación, por ejemplo `https://intranet.example.org/jira`. Para GitHub usar la base de la API, como `https://api.github.com` o `https://git.example.org/api/v3`. Jenkins pide el identificador de usuario y el API token. Los demás usan tokens Bearer. Utilizar cuentas de mínimo privilegio. La comprobación de identidad no garantiza acceso a todos los recursos.

[AMK Vault](https://github.com/ramongranda/agent-memory-kit/tree/050852511194423f992acbfae74f4a9fa514ee0a/crates/amk-vault) captura el token sin eco. El asistente comprueba la identidad antes de guardarlo. Cada cliente local reutiliza la misma entrada con el mismo usuario del sistema y configuración. Los archivos JSON en el directorio de configuración de usuario bajo `agent-devops-kit` contienen la URL y el usuario de Jenkins. Hay un único perfil y una cuenta por servicio. Cambiar de destino conserva la entrada anterior en el llavero.

Al repetir setup, pulsar Enter para reutilizar, escribir `edit` para cambiar el destino o `skip` para omitir la comprobación sin desactivar el servicio. Cuando se confirme la caducidad, ejecutar por ejemplo `agent-devops-kit renew jira`. Los identificadores son `jenkins`, `jira`, `confluence`, `github` y `sonar`. La renovación es manual. Los fallos de acceso no borran ni reemplazan tokens.

## Conexión MCP

Configurar cada cliente con transporte stdio, ruta absoluta al binario instalado y sin argumentos ni tokens. La ejecución sin argumentos inicia MCP. Ejemplos de argumentos para la herramienta `devops_read`, uno por llamada.

```json
{"request":{"service":"jenkins","job":"team/demo","build":3}}
{"request":{"service":"jira","issue":"ABC-1"}}
{"request":{"service":"confluence","page":7}}
{"request":{"service":"github","owner":"org","repo":"demo","run":9}}
{"request":{"service":"sonar","project":"demo"}}
```

Devuelve estado de build, resumen de incidencia, metadatos de página, estado de ejecución o quality gate, respectivamente. Se limitan los campos y el texto. La herramienta `preview_log` solo procesa muestras sintéticas aportadas por el cliente. No enviar logs reales.

## Jira Server y Data Center

La herramienta `jira_search` acepta JQL y devuelve clave, resumen, estado y responsable. Por defecto devuelve diez incidencias y admite entre una y 25. Para continuar, usar `next_start` como nuevo `start`. Evitar datos sensibles en el filtro porque la búsqueda usa una URL GET.

```json
{"jql":"project = ABC AND resolution = Unresolved ORDER BY updated DESC","start":0,"limit":5}
```

Para consultar las transiciones disponibles, llamar a `jira_transitions` con `{"issue":"ABC-1"}`. Usar el ID de la transición, que puede diferir del ID del estado de destino.

### Cambios con revisión local

`jira_preview` prepara una propuesta por llamada. El cliente recibe el destino, la cuenta, los valores anteriores y nuevos y un identificador de aprobación. Ejemplos independientes en formato JSON Lines.

```jsonl
{"issue":"ABC-1","change":{"action":"edit","summary":"Actualizar índice","description":"Revisar el índice al publicar"}}
{"issue":"ABC-1","change":{"action":"comment","body":"Validado en pruebas"}}
{"issue":"ABC-1","change":{"action":"transition","id":"31"}}
```

MCP no ofrece una operación de envío. La persona responsable puede ejecutar `agent-devops-kit approve ID` en su terminal, sustituyendo ID por `approval_id`. Revisar el host, la cuenta y el cambio completo antes de escribir la clave de la tarea. Otra respuesta cancela la propuesta. Cada intento consume el borrador, que caduca en diez minutos. Los borradores incluyen el contenido propuesto en texto local bajo `jira-drafts` en el directorio de configuración. Se eliminan al consumirlos y se limpian los caducados al preparar otra propuesta.

El puente vuelve a comprobar la tarea tras la confirmación. Existe una pequeña ventana de concurrencia entre la última lectura y la escritura. Ante un resultado incierto, consultar Jira antes de preparar otra propuesta. Las transiciones que requieran campos adicionales pueden ser rechazadas. Las cuentas necesitan los permisos de Jira correspondientes.

La confirmación interactiva evita escrituras mediante MCP, pero un proceso con acceso a una terminal bajo la misma cuenta podría automatizarla. Para una separación estricta, limitar la cuenta de Jira a lectura o aislar al agente del entorno de aprobación.

## Consola de Jenkins

Usar la herramienta MCP `jenkins_log` con un build concreto. Ejemplo para localizar fallos con una línea de contexto a cada lado.

```json
{"job":"team/demo","build":3,"context":true}
```

Por defecto busca error, fail, exception, fatal y panic. Para buscar otro texto, añadir `"contains":"timeout"` (literal, sin distinguir mayúsculas ASCII). La respuesta agrupa líneas repetidas e indica su frecuencia y la posición de la primera aparición dentro del fragmento. Los números de línea comienzan en 1 en cada fragmento.

1. Mientras `next_skip` tenga valor, repetir la llamada con ese valor en `skip` y mantener `start` y el filtro. Cada página devuelve hasta seis grupos y vuelve a consultar Jenkins.
2. Si `more_data` es verdadero, usar `next_start` como nuevo `start` y reiniciar `skip` en cero. Esperar antes de repetir si el desplazamiento no cambió. El proceso conserva los últimos 128 desplazamientos emitidos para builds en curso. Al reiniciar, comenzar en cero.
3. Si `truncated` es verdadero se alcanzó el límite de 4096 grupos distintos. Acotar la búsqueda con `contains` antes de avanzar.

El puente rechaza respuestas de más de 8 MiB y espera texto UTF-8. Omite líneas de más de 8192 bytes y acorta cada extracto a 240 bytes. Oculta líneas con el token configurado o indicios de secretos antes de buscar. Este filtro puede ocultar coincidencias y dejar pasar datos sensibles. Mantener el enmascarado de credenciales en Jenkins y habilitar solo builds aptos para compartir con el cliente de IA.

## Límites del prototipo

El proceso local carga credenciales mediante la biblioteca AMK. Los clientes conectados pueden consultar los recursos que permitan esas cuentas mediante las operaciones expuestas. Usar solo clientes de confianza. Los datos devueltos pueden incluir texto sensible o instrucciones maliciosas. No se han validado instalaciones corporativas ni la ejecución nativa de Windows. El aislamiento del broker en otro proceso, la detección automática de caducidad y los logs de GitHub Actions siguen en el [plan](PLAN.md).

## Validación

```sh
cargo test --locked
cargo build --locked
python3 smoke.py
```

En Linux, `bash tests/desktop.sh` ejecuta la prueba completa con un llavero desechable y HTTPS local. Requiere OpenSSL, dbus-run-session, gnome-keyring-daemon y python3-pexpect. No ejecutar el archivo Python de esa prueba fuera del script aislado.
