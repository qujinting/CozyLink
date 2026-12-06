import 'controller.dart';

/// 时间线里的一项。
///
/// **段分隔不是消息**：它没有 event_id、不参与排序，只是"从这里开始换了一台设备
/// 独立记录"的标记。以前这种判断要塞进气泡里（看相邻两条的 segment_id 变没变），
/// 搜索、未读、跳转都会重复这段逻辑，所以提成类型。
sealed class TimelineItem {
  const TimelineItem();
}

/// 一条消息（自己发的或别人发的）
class MsgItem extends TimelineItem {
  const MsgItem(this.message, {required this.mine});

  final Message message;
  final bool mine;
}

/// 段起点分隔条：`以下为「出差本」在 11-28 14:02 独立记录`
class SegmentItem extends TimelineItem {
  const SegmentItem({
    required this.startAt,
    required this.device,
    required this.count,
  });

  /// 段起始时间（ms）
  final int startAt;

  /// 本段首条消息的发送者（hex）。段没有单独的 creator 列，用首条消息反推。
  final String device;

  /// 本段消息条数
  final int count;
}

/// 按段分组，把消息列表摊成时间线。
///
/// 规则：**第一段不出分隔条**（对话总得有个开头），之后每换一段插一条。
/// 段内条数在这里一次数完，界面不用再回头遍历。
List<TimelineItem> buildTimeline(
  List<Message> messages, {
  required String me,
}) {
  final items = <TimelineItem>[];
  var i = 0;
  var first = true;

  while (i < messages.length) {
    final seg = messages[i].segmentId;
    var j = i;
    while (j < messages.length && messages[j].segmentId == seg) {
      j++;
    }

    if (!first) {
      items.add(
        SegmentItem(
          startAt: messages[i].segmentStartTs,
          device: messages[i].sender,
          count: j - i,
        ),
      );
    }
    first = false;

    for (var k = i; k < j; k++) {
      items.add(MsgItem(messages[k], mine: messages[k].sender == me));
    }
    i = j;
  }
  return items;
}
