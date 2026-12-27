package io.github.yawasau.speedbackup.webview

import org.json.JSONObject

// An overlay edits top-level keys only. Never mutate the shared children.
// NativeSession.publish still detaches the entire frame before localization
// or cross-thread delivery. UI consumers only read the published snapshot.
internal fun JSONObject.copyForRender():JSONObject {
    val result=JSONObject()
    val names=keys()
    while(names.hasNext()){
        val key=names.next()
        result.put(key,get(key))
    }
    return result
}
