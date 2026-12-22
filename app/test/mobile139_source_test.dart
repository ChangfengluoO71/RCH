import 'package:app/store/mobile139_session.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/home_page.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('移动云盘书源根目录默认 / 且需要会话', () {
    final source = BookSource(id: '139_test', type: '139', name: '移动云盘');
    expect(source.isMobile139, isTrue);
    expect(source.needsSession, isTrue);
    expect(source.effectiveRootPath, '/');
    expect(source.capabilityDisplay.label, '移动云盘');

    final custom = BookSource(
      id: '139_folder',
      type: '139',
      name: '移动云盘',
      rootId: 'abc123',
    );
    expect(custom.effectiveRootPath, 'abc123');
  });

  test('只有明确的登录失效错误触发重新扫码', () {
    expect(
      isMobile139AuthExpiredError(
        Exception('移动云盘登录已失效，请重新扫码登录'),
      ),
      isTrue,
    );
    expect(
      isMobile139AuthExpiredError(Exception('移动云盘 API HTTP 401')),
      isTrue,
    );
    expect(
      isMobile139AuthExpiredError(Exception('移动云盘 API 错误(404): 目录不存在')),
      isFalse,
    );
    expect(
      isMobile139AuthExpiredError(Exception('网络连接失败')),
      isFalse,
    );
  });

  testWidgets('添加移动云盘书源只显示扫码登录与选择文件夹，不提供粘贴框', (tester) async {
    await tester.pumpWidget(
      const MaterialApp(home: Scaffold(body: AddSourceDialog(initialType: '139'))),
    );
    await tester.pump();
    expect(find.text('扫码登录（中国移动云盘 App）'), findsOneWidget);
    expect(find.text('选择文件夹（自动填根文件夹 ID）'), findsOneWidget);
    expect(find.textContaining('Cookie'), findsNothing);
    expect(find.textContaining('Authorization'), findsNothing);
    expect(tester.takeException(), isNull);
  });
}
