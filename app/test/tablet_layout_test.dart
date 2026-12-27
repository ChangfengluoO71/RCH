import 'package:app/store/library_store.dart';
import 'package:app/ui/common.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  tearDown(() {
    LibraryStore.instance.settings.tabletLayout = 'auto';
    debugDefaultTargetPlatformOverride = null;
  });

  Widget harness(Size size, void Function(BuildContext) capture) => MediaQuery(
    data: MediaQueryData(size: size),
    child: Builder(
      builder: (context) {
        capture(context);
        return const SizedBox();
      },
    ),
  );

  testWidgets('isCompact：手机宽度（<600dp）恒为紧凑布局', (tester) async {
    bool compact = true;
    await tester.pumpWidget(
      harness(const Size(400, 800), (c) => compact = isCompact(c)),
    );
    expect(compact, isTrue);
  });

  testWidgets('isCompact：平板竖屏用手机模板，横屏用电脑模板', (tester) async {
    tester.view.physicalSize = const Size(800, 1280);
    tester.view.devicePixelRatio = 1;
    tester.view.display.size = const Size(800, 1280);
    tester.view.display.devicePixelRatio = 1;
    try {
      debugDefaultTargetPlatformOverride = TargetPlatform.android;
      LibraryStore.instance.settings.tabletLayout = 'auto';
      bool compact = false;
      await tester.pumpWidget(
        harness(const Size(800, 1280), (c) => compact = isCompact(c)),
      );
      expect(compact, isTrue);

      await tester.pumpWidget(
        harness(const Size(1280, 800), (c) => compact = isCompact(c)),
      );
      expect(compact, isFalse);

      LibraryStore.instance.settings.tabletLayout = 'desktop';
      await tester.pumpWidget(
        harness(const Size(800, 1280), (c) => compact = isCompact(c)),
      );
      expect(compact, isFalse);
    } finally {
      debugDefaultTargetPlatformOverride = null;
      tester.view.reset();
      tester.view.display.reset();
    }
  });

  testWidgets('isCompact：平板宽度下 tabletLayout=mobile 用手机布局', (tester) async {
    LibraryStore.instance.settings.tabletLayout = 'mobile';
    bool compact = false;
    await tester.pumpWidget(
      harness(const Size(800, 1280), (c) => compact = isCompact(c)),
    );
    expect(compact, isTrue);
  });

  testWidgets('Android auto tablet keeps its mode in split screen', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(450, 900);
    tester.view.display.size = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    LayoutProfile? profile;
    try {
      debugDefaultTargetPlatformOverride = TargetPlatform.android;
      await tester.pumpWidget(
        harness(const Size(450, 900), (c) => profile = resolveLayoutProfile(c)),
      );
      expect(profile!.tablet, isTrue);
      expect(profile!.compact, isTrue);
      expect(profile!.lockPortrait, isFalse);

      LibraryStore.instance.settings.tabletLayout = 'mobile';
      await tester.pumpWidget(
        harness(const Size(800, 900), (c) => profile = resolveLayoutProfile(c)),
      );
      expect(profile!.tablet, isFalse);
      expect(profile!.compact, isTrue);
      expect(profile!.lockPortrait, isTrue);
    } finally {
      debugDefaultTargetPlatformOverride = null;
      tester.view.reset();
      tester.view.display.reset();
    }
  });

  testWidgets(
    'Android phone auto stays portrait even when the reader rotated',
    (tester) async {
      tester.view.display.size = const Size(900, 450);
      tester.view.devicePixelRatio = 1;
      LayoutProfile? profile;
      try {
        debugDefaultTargetPlatformOverride = TargetPlatform.android;
        await tester.pumpWidget(
          harness(
            const Size(900, 450),
            (c) => profile = resolveLayoutProfile(c),
          ),
        );
        expect(profile!.tablet, isFalse);
        expect(profile!.lockPortrait, isTrue);
      } finally {
        debugDefaultTargetPlatformOverride = null;
        tester.view.reset();
        tester.view.display.reset();
      }
    },
  );
}
