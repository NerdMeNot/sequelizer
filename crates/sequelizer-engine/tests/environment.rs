use sequelizer_engine::Protection;

#[test]
fn a_new_connection_s_kind_is_guessed_from_its_names() {
    let guess = Protection::guess;
    assert_eq!(
        guess("db-prod.internal", "orders"),
        Some(Protection::Protected)
    );
    assert_eq!(
        guess("db.internal", "orders_live"),
        Some(Protection::Protected)
    );
    assert_eq!(guess("db-stg.internal", "orders"), Some(Protection::Shared));
    // "preprod" is a word of its own, not "prod".
    assert_eq!(
        guess("preprod.internal", "orders"),
        Some(Protection::Shared)
    );
    // Both words: the stricter wins.
    assert_eq!(
        guess("prod-stg.internal", "orders"),
        Some(Protection::Protected)
    );
    assert_eq!(
        guess("localhost", "orders_prod"),
        Some(Protection::Personal)
    );
    assert_eq!(guess("127.0.0.1", "x"), Some(Protection::Personal));
    // Every name in a cluster ends so, production's too.
    assert_eq!(guess("db.shop.svc.cluster.local", "x"), None);
    assert_eq!(
        guess("db.prod.svc.cluster.local", "x"),
        Some(Protection::Protected)
    );
    assert_eq!(
        guess("DB-PROD.example.com", ""),
        Some(Protection::Protected)
    );
    // A word inside another isn't one: "product", "produce".
    assert_eq!(guess("products.internal", "orders"), None);
    assert_eq!(guess("db.internal", "orders"), None);
}
