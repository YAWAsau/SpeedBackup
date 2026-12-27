package io.github.yawasau.speedbackup.webview

import org.json.JSONArray
import org.json.JSONObject
import java.util.IdentityHashMap

/**
 * Terminal text is literal in every locale. Freeze all decoder-owned fields once,
 * including Run.text, which can still be edited by the decoder. Mutable JSON and
 * the decoder's buffers never travel with the window.
 */
internal class NativeConsoleLine(
    private val id:String,
    private val label:String,
    private val level:Int,
    val from:Long,
    val next:Long,
    runs:List<NativeLogDecoder.Run>
) {
    private class Span(run:NativeLogDecoder.Run) {
        val text=run.text
        val color=run.color
        val weight=run.weight
    }
    private val spans=Array(runs.size){Span(runs[it])}
    val length get()=label.length

    fun node():JSONObject {
        val parts=JSONArray()
        for(span in spans)parts.put(JSONObject().put("text",span.text).put("color",span.color).put("weight",span.weight))
        val row=JSONObject().put("id",id).put("kind","log").put("label",label)
            .put("anomalyLevel",level).put("from",from).put("next",next).put("spans",parts)
        if(level>=2)row.put("error",true)
        return row
    }
}

internal class NativeLogWindow(val at:Int,visible:Collection<NativeConsoleLine>) {
    private val lines=visible.toTypedArray()
    val size get()=lines.size
    operator fun get(index:Int)=lines[index]
}

/**
 * Layout worker only. Rebuild the original order on the private screen copy
 * before validation. Never edit the session's node array or share JSON between
 * workers. Only the last visible window is retained, independent of log IDs.
 */
internal class NativeLogNodes {
    private var previous=IdentityHashMap<NativeConsoleLine,JSONObject>()
    private var current=IdentityHashMap<NativeConsoleLine,JSONObject>()

    fun attach(model:JSONObject,window:NativeLogWindow?) {
        if(window==null){
            previous.clear()
            return
        }
        val screen=model.getJSONObject("screen")
        val controls=screen.getJSONArray("nodes")
        require(screen.getString("key")=="console" && window.at in 0..controls.length())
        require(window.size<=NativeLogCache.MAX_ROWS)
        val nodes=JSONArray()
        try {
            for(i in 0 until window.at)nodes.put(controls.getJSONObject(i))
            for(i in 0 until window.size){
                val line=window[i]
                val node=previous[line]?:line.node()
                current[line]=node
                nodes.put(node)
            }
            for(i in window.at until controls.length())nodes.put(controls.getJSONObject(i))
            screen.put("nodes",nodes)
            val old=previous
            previous=current
            current=old
        } finally {
            current.clear()
        }
    }
}
