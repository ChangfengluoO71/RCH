import 'package:flutter/material.dart';

bool useAdaptiveSearchScope(
  TargetPlatform platform, {
  required bool tablet,
  required bool web,
}) =>
    !web &&
    (platform == TargetPlatform.windows ||
        (platform == TargetPlatform.android && tablet));

class AdaptiveSearchSummary extends StatelessWidget {
  const AdaptiveSearchSummary({super.key, required this.global, this.count});

  final bool global;
  final int? count;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Wrap(
      spacing: 8,
      runSpacing: 4,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Icon(global ? Icons.public : Icons.filter_list, size: 16),
        Semantics(
          header: true,
          child: Text(
            global ? '跨书源搜索' : '当前视图筛选',
            style: theme.textTheme.labelLarge,
          ),
        ),
        if (count case final value?)
          Text(
            '$value 本',
            style: theme.textTheme.bodySmall?.copyWith(
              color: theme.colorScheme.onSurfaceVariant,
            ),
          ),
      ],
    );
  }
}
