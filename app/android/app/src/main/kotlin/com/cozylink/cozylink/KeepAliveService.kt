package com.cozylink.cozylink

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Intent
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat

/**
 * 只做一件事：挂一条常驻通知，让系统别在传文件时把进程回收掉。
 *
 * 刻意做成 START_NOT_STICKY：被杀了不要自动重启。
 * 这不是守护进程，用户关掉应用就该真的结束；需要继续同步时，
 * 用户重新打开应用即可（数据都在本地，不会丢）。
 */
class KeepAliveService : Service() {
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val text = intent?.getStringExtra("text") ?: "正在后台保持连接"
        ensureChannel()

        val notification: Notification = NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("小窝互联")
            .setContentText(text)
            .setSmallIcon(android.R.drawable.stat_sys_upload)
            .setOngoing(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .build()

        startForeground(NOTIFICATION_ID, notification)
        return START_NOT_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun ensureChannel() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val manager = getSystemService(NotificationManager::class.java) ?: return
        if (manager.getNotificationChannel(CHANNEL_ID) != null) return

        val channel = NotificationChannel(
            CHANNEL_ID,
            "后台同步",
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description = "保持局域网连接与传输，仅在后台同步期间显示"
            setShowBadge(false)
        }
        manager.createNotificationChannel(channel)
    }

    companion object {
        private const val CHANNEL_ID = "cozylink.keepalive"
        private const val NOTIFICATION_ID = 4701
    }
}
