package dev.ayeaye.widget;

import android.app.PendingIntent;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProvider;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.widget.RemoteViews;

// A tap opens the installed Aye, Aye web app at /?talk=1, which starts Butler listening.
public class TalkWidget extends AppWidgetProvider {
  @Override
  public void onUpdate(Context context, AppWidgetManager manager, int[] ids) {
    Uri talk = Uri.parse(context.getString(R.string.ayeaye_url) + "/?talk=1#butler");
    Intent open = new Intent(Intent.ACTION_VIEW, talk).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
    RemoteViews views = new RemoteViews(context.getPackageName(), R.layout.widget);
    views.setOnClickPendingIntent(R.id.talk, PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE));
    manager.updateAppWidget(ids, views);
  }
}
