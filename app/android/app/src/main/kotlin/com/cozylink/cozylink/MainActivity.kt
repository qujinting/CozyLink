package com.cozylink.cozylink

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.OpenableColumns
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import java.io.File
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

/**
 * 平台侧能力：应用目录、mDNS 组播锁、后台保活。
 *
 * 为什么需要这些：
 *  - Android 默认丢弃组播包，不拿 MulticastLock 就发现不了同网段设备；
 *  - 切后台后系统随时回收进程，正在跑的传输会断，要靠前台服务撑住；
 *  - 屏幕熄灭后 CPU 会休眠，传文件需要 partial WakeLock。
 *
 * 这些锁只在"引擎运行 / 后台同步"期间持有，回到前台立即释放。
 */
class MainActivity : FlutterActivity() {
    private var multicastLock: WifiManager.MulticastLock? = null
    private var wakeLock: PowerManager.WakeLock? = null

    /** 选文件是异步的：结果要等用户在系统 UI 里点完，所以先把 result 存下来 */
    private var pendingPick: MethodChannel.Result? = null

    private fun startPick(result: MethodChannel.Result) {
        if (pendingPick != null) {
            result.error("busy", "上一次选择还没结束", null)
            return
        }
        pendingPick = result
        // 用系统文件选择器：不引第三方插件，也不申请存储权限
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
        }
        @Suppress("DEPRECATION")
        startActivityForResult(intent, PICK_REQUEST)
    }

    @Deprecated("FlutterActivity 仍走 onActivityResult，这里没有引入 androidx.activity 依赖")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == PICK_REQUEST) {
            val reply = pendingPick
            pendingPick = null
            val uri = data?.data
            if (reply == null) {
                super.onActivityResult(requestCode, resultCode, data)
                return
            }
            if (resultCode != RESULT_OK || uri == null) {
                reply.success(null) // 用户取消
                return
            }
            try {
                val name = displayName(uri) ?: "file"
                // 复制到缓存：content:// 的读权限只在本进程有效，
                // 而引擎要按路径读它算哈希、登记为源
                val out = File(cacheDir, "picked-${System.currentTimeMillis()}-$name")
                contentResolver.openInputStream(uri).use { input ->
                    requireNotNull(input) { "无法读取所选文件" }
                    out.outputStream().use { input.copyTo(it) }
                }
                reply.success(
                    mapOf(
                        "path" to out.absolutePath,
                        "name" to name,
                        "size" to out.length(),
                    )
                )
            } catch (e: Exception) {
                reply.error("pick_failed", e.message ?: "读取失败", null)
            }
            return
        }
        super.onActivityResult(requestCode, resultCode, data)
    }

    private fun displayName(uri: Uri): String? =
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
            ?.use { c -> if (c.moveToFirst()) c.getString(0) else null }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        requestNotificationPermission()
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, CHANNEL)
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "appDir" -> result.success(filesDir.absolutePath)

                    "multicastOn" -> {
                        acquireMulticast()
                        result.success(true)
                    }

                    "multicastOff" -> {
                        releaseMulticast()
                        result.success(true)
                    }

                    "start" -> {
                        val text = call.argument<String>("text") ?: "正在后台保持连接"
                        startKeepAlive(text)
                        result.success(true)
                    }

                    "pickFile" -> startPick(result)

                    "stop" -> {
                        stopKeepAlive()
                        result.success(true)
                    }

                    else -> result.notImplemented()
                }
            }
    }

    private fun acquireMulticast() {
        if (multicastLock?.isHeld == true) return
        val wifi = applicationContext.getSystemService(WIFI_SERVICE) as WifiManager
        multicastLock = wifi.createMulticastLock("cozylink-mdns").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    private fun releaseMulticast() {
        multicastLock?.let { if (it.isHeld) it.release() }
        multicastLock = null
    }

    private fun startKeepAlive(text: String) {
        val intent = Intent(this, KeepAliveService::class.java).putExtra("text", text)
        ContextCompat.startForegroundService(this, intent)

        if (wakeLock?.isHeld != true) {
            val pm = applicationContext.getSystemService(POWER_SERVICE) as PowerManager
            // 只保 CPU 不保屏幕；不设超时，由 stop 显式释放
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "cozylink:transfer").apply {
                setReferenceCounted(false)
                acquire()
            }
        }
    }

    private fun stopKeepAlive() {
        stopService(Intent(this, KeepAliveService::class.java))
        wakeLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
    }

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val granted = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.POST_NOTIFICATIONS
        ) == PackageManager.PERMISSION_GRANTED
        if (!granted) {
            ActivityCompat.requestPermissions(
                this,
                arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                NOTIF_REQUEST
            )
        }
    }

    override fun onDestroy() {
        // 进程要走了，锁必须还回去，否则别的应用拿不到
        releaseMulticast()
        wakeLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL = "cozylink/keepalive"
        private const val PICK_REQUEST = 4711
        private const val NOTIF_REQUEST = 4701
    }
}
