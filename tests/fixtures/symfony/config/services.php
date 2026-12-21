<?php

use Fixture\Listener;
use Fixture\Processor;
use Fixture\Store;
use Symfony\Component\DependencyInjection\Loader\Configurator\ContainerConfigurator;
use function Symfony\Component\DependencyInjection\Loader\Configurator\service;

return static function (ContainerConfigurator $container): void {
    $container->extension('framework', ['http_method_override' => false]);
    $services = $container->services();
    $services->set('.fixture.store', Store::class)->public();
    $services->set('fixture.visible_store', Store::class)->public();
    $services->set('.fixture.store.second', Store::class)->public();
    $services->alias('.fixture.store.alias', '.fixture.store')->public();
    $services->set('.fixture.processor', Processor::class)
        ->args([['nested' => ['store' => service('.fixture.store')], 'scalar' => '.fixture.store.second']])
        ->public();
    $services->set('fixture.factory_product', Store::class)
        ->factory([service('.fixture.store'), 'create'])
        ->public();
    $services->set('fixture.listener', Listener::class)->tag('kernel.event_subscriber')->public();
};
