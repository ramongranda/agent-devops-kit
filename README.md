# Agent DevOps Kit

Puente local de solo lectura en Rust para clientes MCP por stdio. Accede directamente por HTTPS a Jenkins, Jira y Confluence Server/Data Center, GitHub Actions y SonarQube Server. No requiere instalar MCP en los servidores.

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

## Límites del prototipo

El proceso local carga credenciales mediante la biblioteca AMK. Los clientes conectados pueden consultar los recursos que permitan esas cuentas mediante las operaciones expuestas. Usar solo clientes de confianza. Los datos devueltos pueden incluir texto sensible o instrucciones maliciosas. No se han validado instalaciones corporativas ni la ejecución nativa de Windows. El aislamiento del broker en otro proceso, la detección automática de caducidad, logs remotos y ediciones de Jira siguen en el [plan](PLAN.md).

## Validación

```sh
cargo test --locked
cargo build --locked
python3 smoke.py
```

En Linux, `bash tests/desktop.sh` ejecuta la prueba completa con un llavero desechable y HTTPS local. Requiere OpenSSL, dbus-run-session, gnome-keyring-daemon y python3-pexpect. No ejecutar el archivo Python de esa prueba fuera del script aislado.
