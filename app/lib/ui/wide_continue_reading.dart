import 'package:flutter/material.dart';

bool showWideContinueReading(
  TargetPlatform platform, {
  required bool tablet,
  required bool unfiltered,
}) =>
    unfiltered &&
    (platform == TargetPlatform.windows ||
        (platform == TargetPlatform.android && tablet));

T? latestReadable<T>(
  Iterable<T> records, {
  required int Function(T, T) compareFreshness,
  required bool Function(T) canRead,
}) {
  T? latest;
  for (final record in records) {
    if (!canRead(record)) continue;
    final previous = latest;
    if (previous == null || compareFreshness(record, previous) > 0) {
      latest = record;
    }
  }
  return latest;
}

class WideContinueReading extends StatelessWidget {
  const WideContinueReading({
    super.key,
    required this.title,
    required this.page,
    required this.onOpen,
  });

  final String title;
  final int page;
  final VoidCallback onOpen;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Material(
      borderRadius: BorderRadius.circular(10),
      color: theme.colorScheme.surfaceContainer,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
        child: Row(
          children: [
            const Icon(Icons.menu_book_outlined),
            const SizedBox(width: 12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title, maxLines: 2, overflow: TextOverflow.ellipsis),
                  Text('读到第 $page 页', style: theme.textTheme.bodySmall),
                ],
              ),
            ),
            TextButton(
              onPressed: onOpen,
              style: TextButton.styleFrom(minimumSize: const Size(48, 48)),
              child: const Text('继续阅读'),
            ),
          ],
        ),
      ),
    );
  }
}
