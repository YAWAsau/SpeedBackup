package io.github.yawasau.speedbackup.webview

// Translate only the session prefix. The caller still compares the entire
// resulting route with the declared parent before updating the snapshot.
internal fun nativeSavedParentRoute(route:String,old:String,current:String):String? {
    if(route.any{it.isISOControl()})return null
    if(!route.startsWith("submenu:"))return route
    if(old.isBlank() || current.isBlank() || ':' in old || ':' in current ||
        current.any{it.isISOControl()} ||
        !route.startsWith("submenu:$old:"))return null
    return "submenu:$current:"+route.removePrefix("submenu:$old:")
}

// Only controller-declared presentation models can supply a missing parent.
// Dynamic group labels and epochs remain opaque. New page families opt in here.
internal fun nativePreviewParentAllowed(
    child:String, route:String, explicit:String, managed:Boolean,
    menu:Boolean, schedule:Boolean, screen:String, speedTest:Boolean, management:Boolean
):Boolean {
    if(route.isBlank() || route==child || route.any{it.isISOControl()})return false
    if((menu && schedule) || ((menu || schedule) && screen.isNotEmpty()))return false
    if(explicit.isNotEmpty()){
        if(route!=explicit)return false
    }else if(!managed)return false
    val menuScreen=screen.startsWith("menu:")
    val local=route.startsWith("local-restore::") || route=="local-restore:sets" ||
        route=="local-restore:theme" || (route.startsWith("local-restore:about:") && screen=="menu:about")
    if(route=="branch:diagnostics" || route=="branch:manage"){
        return (menu || menuScreen) && (if(route=="branch:diagnostics")speedTest else management)
    }
    if(explicit.isEmpty() && !menu)return false
    return when {
        menu -> route.startsWith("menu::") || route=="menu:theme" ||
            local || route.startsWith("submenu:")
        schedule -> route=="menu:schedule" || route=="menu:schedule:history"
        menuScreen -> route.startsWith("submenu:") || local ||
            (screen=="menu:about" && route.startsWith("menu:about:"))
        screen=="editor:rows:blacklist" || screen=="editor:rows:whitelist" || screen=="editor:rows:system" -> route==screen
        screen=="editor:apps" -> route.startsWith("editor:apps:") &&
            route.removePrefix("editor:apps:").toIntOrNull()?.let{it>=0}==true
        screen=="editor:backup" || screen=="editor:restore" -> route=="$screen:settings"
        else -> false
    }
}

// A refresh can fill a missing parent without moving the top or starting a transition.
// Returns true for a pop, false for a push and null for a refresh.
internal fun <K : Any> MutableList<K>.acceptNativeRoute(
    key: K, root: Boolean, parent: K?, canRestore: Boolean
): Boolean? {
    if (lastOrNull() == key) {
        // On reattach the console may become returnable only after the first poll.
        // Never replace a live predecessor or dispatch a second push/pop.
        if (size == 1 && !root && canRestore && parent != null && parent != key) add(0, parent)
        return null
    }
    if (root && firstOrNull() != key) clear()
    val index = indexOf(key)
    if (index >= 0) {
        while (lastIndex > index) removeAt(lastIndex)
    } else {
        add(key)
    }
    if (!root && parent != null && parent != key) {
        val at = indexOf(parent)
        if (at >= 0) {
            // Drop transient pages in the same update as the new destination.
            while (lastIndex > at + 1) removeAt(at + 1)
        } else if (canRestore) {
            add(lastIndex, parent)
        }
    }
    while (size > 32) removeAt(1)
    return index >= 0
}

// Only the foreground sheet moves. Parent content stays registered at its final
// coordinates throughout a push, predictive cancellation or committed return.
internal fun nativeSlideFraction(depth: Float): Float = (-depth).coerceIn(0f, 1f)
