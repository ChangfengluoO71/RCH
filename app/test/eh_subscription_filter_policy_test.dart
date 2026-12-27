import 'package:app/store/eh_subscription_store.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test("legacy policy migration preserves a user's saved download ladder", () {
    final existingTiers = [
      {'min_age_years': 5.0, 'min_downloads': 1875},
      {'min_age_years': 0.0, 'min_downloads': 175},
    ];

    final migrated = EhSubscriptionStore.migrateFilterPolicyRules(
      oldRules: {
        'filter_policy_version': 0,
        'min_rating': 4.0,
        'age_tiers': existingTiers,
      },
      defaultRules: {
        'age_tiers': [
          {'min_age_years': 5.0, 'min_downloads': 2000},
          {'min_age_years': 0.0, 'min_downloads': 100},
        ],
      },
    );

    expect(migrated['age_tiers'], existingTiers);
    expect(migrated['min_rating'], 4.4);
    expect(migrated['filter_policy_version'], 1);
  });

  test('scan policy migration upgrades legacy 10-page default to 50', () {
    final defaults = {
      'pages': 50,
      'incremental_scan': true,
      'full_scan_interval_days': 7,
    };
    final upgraded = EhSubscriptionStore.migrateScanPolicyRules(
      oldRules: {'pages': 10},
      defaultRules: defaults,
    );
    expect(upgraded['scan_policy_version'], 1);
    expect(upgraded['pages'], 50);
    expect(upgraded['incremental_scan'], isTrue);
    expect(upgraded['full_scan_interval_days'], 7);

    final kept = EhSubscriptionStore.migrateScanPolicyRules(
      oldRules: {'pages': 8},
      defaultRules: defaults,
    );
    expect(kept['pages'], 8);

    final already = EhSubscriptionStore.migrateScanPolicyRules(
      oldRules: {'scan_policy_version': 1, 'pages': 12},
      defaultRules: defaults,
    );
    expect(already['pages'], 12);
  });
}
