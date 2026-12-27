package io.github.yawasau.speedbackup.webview

fun main() {
    fun allowed(route:String,explicit:String=route,menu:Boolean=true,screen:String="",schedule:Boolean=false,
                speed:Boolean=false,management:Boolean=false,managed:Boolean=false) =
        nativePreviewParentAllowed("console",route,explicit,managed,menu,schedule,screen,speed,management)
    fun restored(previous:String,expected:String) =
        nativeSavedParentRoute(previous,"old","new")?.let{allowed(it,expected)}==true
    check(nativeSavedParentRoute("submenu:old:a","old","new")=="submenu:new:a")
    check(nativeSavedParentRoute("submenu:old:a","old","new\n")==null)
    check(restored("submenu:old:","submenu:new:"))
    check(restored("submenu:old:a:b","submenu:new:a:b"))
    check(!restored("submenu:old:a","submenu:new:b"))
    check(!restored("submenu:foreign:a","submenu:new:a"))
    check(!restored("submenu:a","submenu:new:a"))
    check(!restored("submenu:old:x\n","submenu:new:x"))
    check(!restored("menu:theme","menu::"))
    check(restored("menu:theme","menu:theme"))
    check(allowed("menu::","",managed=true))
    check(allowed("menu::id:backup"))
    check(allowed("menu:theme"))
    check(allowed("menu:about:",menu=false,screen="menu:about"))
    check(allowed("submenu:epoch:",menu=false,screen="menu:"))
    check(allowed("local-restore:sets",menu=false,screen="menu:"))
    check(allowed("menu:schedule:history",menu=false,schedule=true))
    check(allowed("editor:apps:0",menu=false,screen="editor:apps"))
    check(allowed("editor:backup:settings",menu=false,screen="editor:backup"))
    check(allowed("editor:rows:system",menu=false,screen="editor:rows:system"))
    check(allowed("branch:diagnostics","",menu=false,screen="menu:",speed=true,managed=true))
    check(allowed("branch:manage","",management=true,managed=true))
    check(!allowed("branch:manage","",speed=true,managed=true))
    check(!allowed("menu::",""))
    check(!allowed("menu::",screen="editor:apps"))
    check(!allowed("local-restore:submit"))
    check(!allowed("editor:unknown:settings",menu=false,screen="editor:unknown"))
    check(!allowed("editor:rows:unknown",menu=false,screen="editor:rows:unknown"))
    check(!allowed("menu::","menu::id:restore"))
    check(!allowed("editor:apps:1",menu=false,screen="editor:backup"))
    check(!allowed("editor:apps:-1",menu=false,screen="editor:apps"))
    for(bad in listOf("", "console","loading","perform:delete","picker:abc","menu::a\nb","menu:schedule:replay")){
        check(!allowed(bad))
    }
    for (root in listOf("menu::", "directory", "future-root")) {
        val history = mutableListOf<String>()
        fun accept(key: String, parent: String? = null, restore: Boolean = false) =
            history.acceptNativeRoute(key, key == root, parent, restore)
        check(accept(root) == false)
        check(accept("loading", root) == false)
        check(accept("child", root) == false)
        check(history == listOf(root, "child"))
        // Progress, late preview, dialog and handoff frames must not replay movement.
        for (parent in listOf(null, "other", root, "child", null)) {
            check(accept("child", parent, true) == null)
            check(history == listOf(root, "child"))
        }
        check(accept(root) == true)
        check(accept(root) == null)
        check(history == listOf(root))
        accept("child", root)
        history.removeAt(history.lastIndex) // committed predictive pop
        check(accept(root) == null)
        check(history == listOf(root))
        history.clear()
        accept("child", root, true)
        check(history == listOf(root, "child"))
        history.clear()
        accept("child")
        check(accept("child", root, true) == null)
        check(history == listOf(root, "child"))
        check(accept("child", root, true) == null)
        check(accept("child", "other", true) == null)
        check(history == listOf(root, "child"))
        check(accept(root) == true)
        check(accept(root, "other", true) == null)
        check(history == listOf(root))
        repeat(100) { accept("screen-$it", "restored-$it", true) }
        check(history.size == 32 && history.first() == root)
        check(history.takeLast(2) == listOf("restored-99", "screen-99"))
    }
    for (step in 0..100) {
        val fraction = step / 100f
        check(nativeSlideFraction(fraction) == 0f)
        check(nativeSlideFraction(-fraction) == fraction)
    }
    check(nativeSlideFraction(-1.1f) == 1f)
}
