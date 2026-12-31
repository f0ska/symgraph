<?php

use Symfony\Component\Routing\Loader\Configurator\RoutingConfigurator;

return static function (RoutingConfigurator $routes): void {
    $routes->add('fixture.home', '/');
    $routes->alias('fixture.old_home', 'fixture.home');
    $routes->add('fixture.article', ['en' => '/en/article', 'fr' => '/fr/article']);
    $routes->alias('fixture.post.en', 'fixture.article.en');
    // The name ends like a localized route, but the route has no canonical name.
    $routes->add('fixture.plain.en', '/plain');
    $routes->add('fixture.pages.home', '/home')->controller('Fixture\Pages::home');
    $routes->add('fixture.pages.about', '/about')->controller('Fixture\Pages::about');
    $routes->add('fixture.pages.contact', '/contact')->controller('Fixture\Pages::contact');
};
