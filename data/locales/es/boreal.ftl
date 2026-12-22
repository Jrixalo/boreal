# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Boreal — Español (Spanish) Fluent Translation Bundle (es)

app-title = Centro de Software Boreal
app-tagline = Gestión de software para Fedora rápida y verificable

# Contadores y plurales
apps-count = { $count ->
    [zero] Sin aplicaciones
    [one] { $count } aplicación
   *[other] { $count } aplicaciones
}

installed-apps-count = { $count ->
    [zero] Ninguna aplicación instalada
    [one] { $count } aplicación instalada
   *[other] { $count } aplicaciones instaladas
}

packages-count = { $count ->
    [zero] Sin paquetes
    [one] { $count } paquete
   *[other] { $count } paquetes
}

search-results-count = { $count ->
    [zero] No se encontraron aplicaciones coincidentes
    [one] { $count } aplicación coincidente
   *[other] { $count } aplicaciones coincidentes
}

updates-available = { $count ->
    [zero] El sistema está actualizado
    [one] { $count } actualización disponible
   *[other] { $count } actualizaciones disponibles
}

security-updates-available = { $count ->
    [zero] No hay actualizaciones de seguridad pendientes
    [one] { $count } actualización de seguridad disponible
   *[other] { $count } actualizaciones de seguridad disponibles
}

# Actualizaciones en dos carriles
lane1-title = Actualizaciones instantáneas (Sin reinicio)
lane1-subtitle = Flatpaks, herramientas CLI y aplicaciones que se actualizan al instante
lane2-title = Actualizaciones del sistema (Requiere reinicio)
lane2-subtitle = Kernel, controladores, bibliotecas del sistema y firmware UEFI preparados sin conexión
reboot-required-banner = Se requiere reiniciar el sistema para activar las actualizaciones preparadas

# Niveles de confianza (4 pilares)
trust-tier-1 = Nivel 1 · Oficial / Software Libre Verificado
trust-tier-2 = Nivel 2 · Binario Oficial Verificado
trust-tier-3 = Nivel 3 · Empaquetado por la Comunidad
trust-tier-4 = Nivel 4 · Terceros sin Revisión
trust-tier-5 = Nivel 5 · Archivo Local sin Verificar

# Niveles de confinamiento (Ley Antiparadoja)
confinement-strict = Entorno aislado estricto (Solo portales)
confinement-tight = Entorno aislado acotado
confinement-broad = Entorno aislado (Acceso amplio)
confinement-escape = Acceso amplio al anfitrión (Escape de sandbox)
confinement-host = Paquete sin aislamiento en el anfitrión
confinement-unknown = Confinamiento desconocido (sin metadatos)

# Planos declarativos (Blueprints)
blueprint-drift-count = { $count ->
    [zero] La estación de trabajo coincide con el plano
    [one] { $count } diferencia detectada
   *[other] { $count } diferencias detectadas
}
blueprint-converged = La estación de trabajo coincide con el plano { $name }
blueprint-blocked-remote = Plano remoto bloqueado por política de seguridad: { $reason }
blueprint-apply-plan = Plan de convergencia para el plano { $name }
blueprint-repo-confirm = El cambio del repositorio { $repo } requiere confirmación explícita del administrador

# Búsqueda, almacenamiento y sugerencias CLI
search-placeholder = Buscar aplicaciones, herramientas CLI, binarios (rg, fd) u operadores (bin:, verified:)
storage-reclaimable = { $size } recuperables en entornos sin usar, huérfanos y cachés
cli-command-hint = Ejecuta { $cmd } en tu terminal
dry-run-banner = Vista previa de simulación — no se aplicarán cambios al sistema
